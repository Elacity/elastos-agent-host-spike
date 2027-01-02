use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use elastos_common::{localhost::canonicalize_resource_uri, CapsuleManifest, ProviderAuthority};
use elastos_runtime::provider::CheckedExecutable;

use crate::{setup, sources::default_data_dir};

/// The running runtime has been admitted. Call `prepare` immediately before spawn.
#[derive(Debug)]
pub struct AdmittedRuntime {
    path: PathBuf,
    checksum: Option<String>,
}

/// Canonical install path and lowercase sha256. `Ok(None)` with no release.
pub(crate) fn signed_runtime_install(data_dir: &Path) -> anyhow::Result<Option<(PathBuf, String)>> {
    let Some(source) = setup::installed_release_source(data_dir)? else {
        return Ok(None);
    };
    let path = installed_program(&source)?;
    let sha256 = crate::installed_release::read_signed_program(data_dir, &path, &source)?;
    Ok(Some((path, sha256)))
}

pub(crate) fn installed_program(source: &crate::sources::TrustedSource) -> anyhow::Result<PathBuf> {
    std::fs::canonicalize(&source.install_path).map_err(|error| {
        anyhow::anyhow!(
            say!("cli.this_homes_program_is_not_at_install_path"),
            install_path = source.install_path,
            error = error
        )
    })
}

impl AdmittedRuntime {
    /// Hold the admitted bytes. A `dev_mode` source Home holds that path unchecked.
    pub fn prepare(&self) -> anyhow::Result<setup::verified_executable::VerifiedExecutable> {
        if self.checksum.is_none() {
            return setup::verified_executable::VerifiedExecutable::unchecked(&self.path);
        }
        setup::verified_executable::VerifiedExecutable::prepare(&self.path, self.signed_checksum()?)
    }

    /// Compare the check's result with the signed release that is installed now.
    /// An update can have put another one there since the check was made. Call
    /// this last, right before a Runtime is used.
    #[cfg(unix)]
    pub(crate) fn ensure_still_installed(&self, data_dir: &Path) -> anyhow::Result<()> {
        let same = match (signed_runtime_install(data_dir)?, &self.checksum) {
            (Some((path, sha256)), Some(checked)) => {
                path == self.path && *checked == format!("sha256:{sha256}")
            }
            (None, None) => setup::source_home_dev_mode(data_dir),
            _ => false,
        };
        anyhow::ensure!(same, "running binary is not the installed release");
        Ok(())
    }

    pub fn signed_checksum(&self) -> anyhow::Result<&str> {
        self.checksum.as_deref().ok_or_else(|| {
            anyhow::anyhow!("no signed release digest (dev_mode start is unchecked)")
        })
    }
}

/// Admit the running Runtime before this process starts it again.
/// An installed Home admits only bytes that match its signed release.
/// A source Home with no release continues only through `dev_mode = true`.
pub fn checked_running_runtime(data_dir: &Path) -> anyhow::Result<AdmittedRuntime> {
    admit_runtime(
        data_dir,
        || Ok(crate::running_executable::RunningExecutable::current()?.sha256),
        || Ok(std::env::current_exe()?),
    )
}

/// What became of each early check that a Home began.
#[cfg(all(test, unix))]
pub(crate) mod early_admission_test_steps {
    use std::path::{Path, PathBuf};

    static STEPS: std::sync::Mutex<Vec<(PathBuf, &str)>> = std::sync::Mutex::new(Vec::new());

    pub(super) fn note(data_dir: &Path, step: &'static str) {
        STEPS.lock().unwrap().push((data_dir.into(), step));
    }

    pub(crate) fn of(data_dir: &Path) -> Vec<&'static str> {
        let steps = STEPS.lock().unwrap();
        let of_this_home = steps.iter().filter(|(home, _)| home == data_dir);
        of_this_home.map(|(_, step)| *step).collect()
    }
}

/// The same check, started while a launch still does its other work, because
/// reading the whole running program takes a while. It says nothing before it
/// has ended: whoever needs a Runtime waits for [`Self::finish`] first.
pub(crate) struct EarlyAdmission {
    data_dir: PathBuf,
    check: tokio::task::JoinHandle<anyhow::Result<AdmittedRuntime>>,
}

impl EarlyAdmission {
    pub(crate) fn begin(data_dir: &Path) -> EarlyAdmission {
        EarlyAdmission::begin_with(data_dir, checked_running_runtime)
    }

    pub(crate) fn begin_with(
        data_dir: &Path,
        check: impl FnOnce(&Path) -> anyhow::Result<AdmittedRuntime> + Send + 'static,
    ) -> EarlyAdmission {
        #[cfg(all(test, unix))]
        early_admission_test_steps::note(data_dir, "begun");
        let home = data_dir.to_path_buf();
        EarlyAdmission {
            data_dir: data_dir.to_path_buf(),
            check: tokio::task::spawn_blocking(move || check(&home)),
        }
    }

    pub(crate) async fn finish(self, data_dir: &Path) -> anyhow::Result<AdmittedRuntime> {
        anyhow::ensure!(
            self.data_dir == data_dir,
            "the running program was checked for another Home"
        );
        #[cfg(all(test, unix))]
        early_admission_test_steps::note(data_dir, "used");
        self.check.await.context("check the running program")?
    }
}

fn admit_runtime(
    data_dir: &Path,
    running_digest: impl FnOnce() -> anyhow::Result<String>,
    dev_path: impl FnOnce() -> anyhow::Result<PathBuf>,
) -> anyhow::Result<AdmittedRuntime> {
    let Some((install, sha256)) = signed_runtime_install(data_dir)? else {
        if !setup::source_home_dev_mode(data_dir) {
            return Err(setup::missing_trusted_source_error());
        }
        return Ok(AdmittedRuntime {
            path: dev_path()?,
            checksum: None,
        });
    };
    anyhow::ensure!(
        running_digest()? == sha256,
        "running binary is not the installed release"
    );
    Ok(AdmittedRuntime {
        path: install,
        checksum: Some(format!("sha256:{sha256}")),
    })
}

/// Bind a native provider start to the current publisher-signed release.
/// A failed admission stays a refused executable until the bridge reports it.
pub fn checked_native_provider(path: &Path) -> CheckedExecutable {
    checked_native_provider_with_data_dir(&default_data_dir(), path)
}

/// Admit a native provider against the signed release of the Home at
/// `data_dir`, the Home whose state the provider will serve.
pub fn checked_native_provider_with_data_dir(data_dir: &Path, path: &Path) -> CheckedExecutable {
    // Library tests start isolated fixture executables that live outside the
    // Home they run against; an executable inside the Home is always admitted.
    #[cfg(all(test, unix))]
    if path.is_file() && !path.starts_with(data_dir) {
        return crate::test_support::fixture_executable(path).with_home_data_dir(data_dir);
    }
    let admitted = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow::anyhow!("native provider name is invalid"))
        .and_then(|name| setup::verify_installed_component_start(data_dir, name, path))
        // Admission holds the signed bytes; the bridge re-checks the same
        // digest at spawn and runs the bytes it checked (CheckedExecutable).
        .and_then(|verified| {
            let checksum = verified.signed_checksum()?;
            CheckedExecutable::pinned(path, checksum)
                .map(|checked| bind_provider_home(checked, data_dir))
                .map_err(anyhow::Error::msg)
        });
    admitted.unwrap_or_else(|error| {
        CheckedExecutable::refused(
            path,
            format!("provider signed release admission refused: {error}"),
        )
    })
}

/// Release programs a provider program starts itself, by the external
/// requirement its capsule declares. Runtime starts neither, so the provider's
/// own start pins them: `provider_programs_name_every_external_requirement`
/// holds this table to the shipped manifests.
pub(crate) const PROVIDER_HOST_TOOLS: [(&str, &str); 2] = [
    ("ipfs-provider", "kubo"),
    ("tunnel-provider", "cloudflared"),
];

#[cfg(unix)]
fn with_host_tools(mut checked: CheckedExecutable, data: &Path) -> CheckedExecutable {
    for (provider, tool) in PROVIDER_HOST_TOOLS {
        if checked.path().file_name() == Some(std::ffi::OsStr::new(provider)) {
            let path = checked.path().with_file_name(tool);
            let program = setup::checked_host_tool(data, tool, &path);
            checked = checked.with_companion(tool, program);
        }
    }
    if checked.path().file_name() == Some(std::ffi::OsStr::new("media-provider")) {
        for tool in ["ffmpeg", "ffprobe"] {
            let program = crate::protected_content_runtime::imported_media_tool(data, tool);
            checked = checked.with_companion(tool, program);
        }
    }
    checked
}

fn bind_provider_home(checked: CheckedExecutable, data: &Path) -> CheckedExecutable {
    let checked = checked.with_home_data_dir(data);
    #[cfg(unix)]
    let checked = with_host_tools(checked, data);
    // Both makers have checked the file name against the signed component key.
    #[cfg(unix)]
    if checked.path().file_name() == Some(std::ffi::OsStr::new("chain-provider")) {
        return checked.with_chain_restart_check(setup::check_chain_restart);
    }
    checked
}

/// Find a provider binary from an operator override or installed runtime paths.
pub fn find_installed_provider_binary(name: &str) -> Option<PathBuf> {
    let data_dir = default_data_dir();
    let env_name = format!(
        "ELASTOS_{}_BIN",
        name.to_ascii_uppercase().replace('-', "_")
    );

    if let Some(path) = std::env::var_os(env_name) {
        let candidate = PathBuf::from(path);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    if let Some(dir) = std::env::var_os("ELASTOS_CAPSULE_BIN_DIR") {
        let candidate = PathBuf::from(dir).join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    let installed_component = data_dir.join("bin").join(name);
    if installed_component.is_file() {
        return Some(installed_component);
    }

    let installed_capsule = data_dir.join("capsules").join(name).join(name);
    if installed_capsule.is_file() {
        return Some(installed_capsule);
    }

    if let Some(global_data_dir) = dirs::data_dir().map(|dir| dir.join("elastos")) {
        let global_component = global_data_dir.join("bin").join(name);
        if global_component.is_file() {
            return Some(global_component);
        }

        let global_capsule = global_data_dir.join("capsules").join(name).join(name);
        if global_capsule.is_file() {
            return Some(global_capsule);
        }
    }

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            let from_exe = exe_dir.join("../share/elastos/bin").join(name);
            if from_exe.is_file() {
                return Some(from_exe);
            }
        }
    }

    if let Some(path_dirs) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_dirs) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

pub fn verify_component_binary_with_data_dir(
    data_dir: &Path,
    name: &str,
    path: &Path,
) -> anyhow::Result<()> {
    let checksum = setup::verify_installed_component_binary(data_dir, name, path)?;
    tracing::info!(
        "{} binary verified against installed manifest ({})",
        name,
        checksum
    );
    Ok(())
}

pub fn verify_component_binary(name: &str, path: &Path) -> anyhow::Result<()> {
    let data_dir = default_data_dir();
    verify_component_binary_with_data_dir(&data_dir, name, path)
}

pub fn resolve_verified_provider_binary(
    name: &str,
    missing_guidance: &str,
) -> anyhow::Result<CheckedExecutable> {
    let path = find_installed_provider_binary(name)
        .ok_or_else(|| anyhow::anyhow!("{}", missing_guidance))?;
    verify_component_binary(name, &path)?;
    Ok(checked_native_provider(&path))
}

pub fn resolve_verified_native_provider_binary_with_data_dir(
    data_dir: &Path,
    name: &str,
) -> anyhow::Result<Option<PathBuf>> {
    // The gateway owns the Home's model engine. Decide before looking up
    // the shared binary so Stop always has a single owner.
    if name == "model-provider" && crate::host_lock::is_subordinate_managed_runtime() {
        return Ok(None);
    }
    let bin_dir = std::env::var_os("ELASTOS_CAPSULE_BIN_DIR").map(PathBuf::from);
    resolve_verified_native_provider_binary_with_bin_dir(data_dir, name, bin_dir.as_deref())
}

/// A native provider row that the resolver verified: the executable path, the
/// checksum its row names, and the row itself.
struct VerifiedNativeRow {
    path: PathBuf,
    checksum: String,
    component: setup::Component,
}

fn resolve_verified_native_provider_binary_with_bin_dir(
    data_dir: &Path,
    name: &str,
    bin_dir: Option<&Path>,
) -> anyhow::Result<Option<PathBuf>> {
    Ok(resolve_verified_native_row_with_bin_dir(data_dir, name, bin_dir)?.map(|row| row.path))
}

fn resolve_verified_native_row_with_bin_dir(
    data_dir: &Path,
    name: &str,
    bin_dir: Option<&Path>,
) -> anyhow::Result<Option<VerifiedNativeRow>> {
    let manifest_path = data_dir.join("components.json");
    let manifest_bytes = match std::fs::read(&manifest_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(anyhow::anyhow!(
                "cannot resolve native provider '{}': failed to read {}: {}",
                name,
                manifest_path.display(),
                err
            ));
        }
    };
    let manifest: setup::ComponentsManifest =
        serde_json::from_slice(&manifest_bytes).map_err(|err| {
            anyhow::anyhow!(
                "cannot resolve native provider '{}': invalid {}: {}",
                name,
                manifest_path.display(),
                err
            )
        })?;
    let Some(component) = manifest.external.get(name) else {
        return Ok(None);
    };
    setup::validate_provider_runtime(name, component)?;
    let expected_install_path = format!("bin/{name}");
    let install_path = component.install_path.as_deref().ok_or_else(|| {
        anyhow::anyhow!(
            "component '{}' is missing install_path for native provider resolution",
            name
        )
    })?;
    if install_path != expected_install_path {
        anyhow::bail!(
            "component '{}' native provider install_path must be '{}'",
            name,
            expected_install_path
        );
    }
    let installed_path = data_dir.join(install_path);
    let path = bin_dir
        .map(|bin_dir| bin_dir.join(name))
        .unwrap_or(installed_path);
    if !path.is_file() {
        return Ok(None);
    }
    let expected_checksum = setup::resolve_platform_info(component, &setup::detect_platform())
        .and_then(|platform| platform.checksum.as_deref())
        .filter(|checksum| !checksum.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "component '{}' is missing the current platform checksum",
                name
            )
        })?;
    let verified_checksum = setup::verify_installed_component_binary(data_dir, name, &path)?;
    if verified_checksum != expected_checksum {
        anyhow::bail!(
            "component '{}' selected binary checksum differs from the resolving manifest",
            name
        );
    }
    tracing::info!(
        "{} binary verified against installed manifest ({})",
        name,
        verified_checksum
    );
    Ok(Some(VerifiedNativeRow {
        path,
        checksum: verified_checksum,
        component: component.clone(),
    }))
}

pub fn resolve_verified_native_provider_binary(
    name: &str,
) -> anyhow::Result<Option<CheckedExecutable>> {
    // The gateway owns the model journal and the warm engine across Stop and
    // Get. Its managed children share bin/ but must leave that provider to it.
    if name == "model-provider" && crate::host_lock::is_subordinate_managed_runtime() {
        return Ok(None);
    }
    let data_dir = default_data_dir();
    Ok(
        resolve_verified_native_provider_binary_with_data_dir(&data_dir, name)?
            .map(|path| checked_native_provider_with_data_dir(&data_dir, &path)),
    )
}

/// A native provider whose executable, manifest and authority the resolver
/// verified. The fields are private; only `admit_with_bin_dir` writes them.
pub struct AdmittedProvider {
    key: String,
    path: PathBuf,
    checksum: String,
    signer_did: Option<String>,
    authority: ProviderAuthority,
}

/// Manifest bytes compiled into this Runtime. The fence binding is the
/// template match in `rights`, not a second signature on these bytes. A signed
/// capsule member instead uses the manifest admitted from its release.
fn embedded_helper_manifest(key: &str) -> Option<&'static str> {
    match key {
        "localhost-provider" => Some(include_str!(
            "../../../capsules/localhost-provider/capsule.json"
        )),
        "object-provider" => Some(include_str!(
            "../../../../capsules/object-provider/capsule.json"
        )),
        "chain-provider" => Some(include_str!(
            "../../../../capsules/chain-provider/capsule.json"
        )),
        "model-provider" => Some(include_str!(
            "../../../../capsules/model-provider/capsule.json"
        )),
        _ => None,
    }
}

/// A file in the data folder is not authority. The signed binary is the
/// authority against `capsules/<key>/capsule.json`. An owner who installs
/// another signed source is outside this check. A missing file is normal.
/// Anything else is logged and ignored.
fn note_on_disk_helper_manifest(key: &str, path: &Path, embedded: &str) {
    match elastos_common::capsule_manifest_file::read(path) {
        Ok(on_disk) if on_disk == embedded.as_bytes() => {}
        Ok(_) => tracing::warn!(
            "{key} on-disk capsule.json differs from the signed binary; ignoring {}",
            path.display()
        ),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => tracing::warn!(
            "{key} on-disk capsule.json at {} is ignored ({err}); the signed binary is the authority",
            path.display()
        ),
    }
}

impl AdmittedProvider {
    /// `Ok(None)` when no row resolves for `key` here; `Err` when a resolved
    /// row or its manifest does not verify. Signed capsule members use the
    /// manifest admitted from their release. Source and host-only helpers can
    /// use the manifest compiled into this binary.
    pub fn admit(data_dir: &Path, key: &str) -> anyhow::Result<Option<Self>> {
        let bin_dir = std::env::var_os("ELASTOS_CAPSULE_BIN_DIR").map(PathBuf::from);
        let signers = setup::installed_release_signers(data_dir)?;
        Self::admit_with_bin_dir(data_dir, key, bin_dir.as_deref(), &signers)
    }

    /// Admit exact `binary_path` (name must be `key`) against this Home's signed release.
    pub fn admit_path(
        data_dir: &Path,
        key: &str,
        binary_path: &Path,
    ) -> anyhow::Result<Option<Self>> {
        anyhow::ensure!(
            binary_path.file_name().and_then(|n| n.to_str()) == Some(key) && binary_path.is_file(),
            "component '{key}' path {} is refused by name",
            binary_path.display()
        );
        Self::admit_with_bin_dir(
            data_dir,
            key,
            binary_path.parent(),
            &setup::installed_release_signers(data_dir)?,
        )
    }

    fn admit_with_bin_dir(
        data_dir: &Path,
        key: &str,
        bin_dir: Option<&Path>,
        signers: &BTreeMap<String, String>,
    ) -> anyhow::Result<Option<Self>> {
        let Some(row) = resolve_verified_native_row_with_bin_dir(data_dir, key, bin_dir)? else {
            return Ok(None);
        };
        let manifest_path = data_dir.join("capsules").join(key).join("capsule.json");
        let invalid = |err: String| anyhow::anyhow!("cannot admit '{}': {}", key, err);
        let bytes = if let Some(admitted) =
            setup::admit_installed_native_component(data_dir, key, &row.path, None)?
        {
            admitted
        } else if let Some(embedded) = embedded_helper_manifest(key) {
            note_on_disk_helper_manifest(key, &manifest_path, embedded);
            embedded.as_bytes().to_vec()
        } else {
            elastos_common::capsule_manifest_file::read(&manifest_path)
                .map_err(|err| invalid(format!("read {}: {err}", manifest_path.display())))?
        };
        let manifest: CapsuleManifest = serde_json::from_slice(&bytes)
            .map_err(|err| invalid(format!("{}: {err}", manifest_path.display())))?;
        manifest.validate().map_err(invalid)?;
        if manifest.name != key {
            anyhow::bail!("cannot admit '{}': manifest names '{}'", key, manifest.name);
        }
        let runtime = row.component.provider_runtime.as_ref().ok_or_else(|| {
            anyhow::anyhow!("component '{}' is missing provider runtime metadata", key)
        })?;
        if manifest.provides.as_deref().map(canonicalize_resource_uri)
            != Some(canonicalize_resource_uri(&runtime.provides))
        {
            anyhow::bail!(
                "cannot admit '{}': manifest provides {:?}, the row provides '{}'",
                key,
                manifest.provides,
                runtime.provides
            );
        }
        let authority = manifest
            .authority
            .ok_or_else(|| invalid("declares no authority".to_string()))?;
        Ok(Some(Self {
            key: key.to_owned(),
            path: row.path,
            checksum: row.checksum,
            signer_did: signers.get(key).cloned(),
            authority,
        }))
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The admitted bytes as the bridge's spawn-time check. The exact path is
    /// admitted through the signed release; the signed digest is pinned here
    /// and re-checked when the provider starts. A Home with no signed digest,
    /// including `dev_mode`, is refused.
    pub fn checked_executable(&self, data_dir: &Path) -> Result<CheckedExecutable, String> {
        let verified = setup::verify_installed_component_start(data_dir, &self.key, &self.path)
            .map_err(|error| format!("provider signed release admission refused: {error}"))?;
        let signed = verified
            .signed_checksum()
            .map_err(|error| format!("provider signed release admission refused: {error}"))?;
        if signed != self.checksum {
            return Err(
                "provider signed release admission refused: signed digest differs from the admitted row"
                    .to_string(),
            );
        }
        CheckedExecutable::pinned(&self.path, signed)
            .map(|checked| bind_provider_home(checked, data_dir))
    }

    #[allow(dead_code)]
    pub(crate) fn checksum(&self) -> &str {
        &self.checksum
    }

    #[allow(dead_code)]
    pub(crate) fn signer_did(&self) -> Option<&str> {
        self.signer_did.as_deref()
    }

    pub fn authority(&self) -> &ProviderAuthority {
        &self.authority
    }
}

/// A file `open_regular` will admit. The running test binary is used when it
/// already has one link and a private mode; otherwise a byte copy is signed.
#[cfg(all(test, unix))]
pub(crate) struct InstallableRuntime {
    _hold: Option<tempfile::TempDir>,
    pub path: PathBuf,
}

#[cfg(all(test, unix))]
impl InstallableRuntime {
    pub(crate) fn of(exe: &Path) -> InstallableRuntime {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let meta = std::fs::metadata(exe).expect("running binary metadata");
        let installable = meta.is_file()
            && meta.nlink() == 1
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o7022 == 0;
        if installable {
            return InstallableRuntime {
                _hold: None,
                path: exe.to_path_buf(),
            };
        }
        let hold = tempfile::tempdir().unwrap();
        let path = hold.path().join("runtime");
        std::fs::copy(exe, &path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        InstallableRuntime {
            _hold: Some(hold),
            path,
        }
    }
}

/// Runs `test_name` in a child when this process is the parallel test gate.
/// The child is the only place a case may set `TMPDIR` or `ELASTOS_*`.
#[cfg(all(test, unix))]
pub(crate) fn run_isolated(test_name: &str) -> bool {
    run_isolated_with(test_name, &[])
}

/// A program that a test in a child needs and only a compiler can make.
#[cfg(all(test, unix))]
pub(crate) enum Needs<'a> {
    Worker,
    /// Only a system that has a box for an app's own process builds it.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "macos", target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    StopTargetWorker,
    /// The folder of the source of an app.
    Guest(&'a Path),
}

#[cfg(all(test, unix))]
impl Needs<'_> {
    fn place(&self) -> PathBuf {
        match self {
            Needs::Worker => "worker".into(),
            #[cfg(all(
                not(elastos_unsupported_os_check),
                any(target_os = "macos", target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))]
            Needs::StopTargetWorker => "stop-target-worker".into(),
            Needs::Guest(source) => {
                let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
                let place = source.strip_prefix(repo);
                place.expect("an app of this checkout").join("program")
            }
        }
    }

    /// In a child: what its test built before it began. The time of the child
    /// is for the test, so it never waits for a compiler there.
    pub(crate) fn handed_over(&self) -> Option<Vec<u8>> {
        std::env::var_os("ELASTOS_TEST_ISOLATED")?;
        let built = std::env::var_os("ELASTOS_TEST_BUILT").map(PathBuf::from);
        let place = self.place();
        let program = built.and_then(|built| std::fs::read(built.join(&place)).ok());
        Some(program.unwrap_or_else(|| {
            panic!("{place:?} was not built before this child began: name it in run_isolated_with")
        }))
    }
}

/// As `run_isolated`, for a test that needs a compiler. Everything it needs is
/// built here, before the clock of the child runs.
#[cfg(all(test, unix))]
pub(crate) fn run_isolated_with(test_name: &str, needs: &[Needs]) -> bool {
    use crate::worker_load_installed_tests as worker;
    use elastos_common::test_process::TestCommand as _;
    if std::env::var_os("ELASTOS_TEST_ISOLATED").is_some() {
        return true;
    }
    let built = tempfile::tempdir().unwrap();
    for need in needs {
        let place = built.path().join(need.place());
        std::fs::create_dir_all(place.parent().unwrap()).unwrap();
        let program = match need {
            Needs::Worker => worker::worker_binary().to_vec(),
            #[cfg(all(
                not(elastos_unsupported_os_check),
                any(target_os = "macos", target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))]
            Needs::StopTargetWorker => worker::stop_target_worker_binary().to_vec(),
            Needs::Guest(source) => crate::runtime::tests::guest_program(source),
        };
        std::fs::write(place, program).unwrap();
    }
    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .arg("--exact")
        .arg(test_name)
        .env("ELASTOS_TEST_ISOLATED", "1")
        .env("ELASTOS_TEST_BUILT", built.path())
        .test_output()
        .expect("isolated test process");
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success() && text.contains("1 passed"),
        "isolated {test_name} failed: {:?}\n{text}",
        output.status
    );
    false
}

#[cfg(all(test, unix))]
pub(crate) struct ReadonlyTemp {
    _root: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
}

#[cfg(all(test, unix))]
impl ReadonlyTemp {
    pub(crate) fn enter() -> ReadonlyTemp {
        assert!(
            std::env::var_os("ELASTOS_TEST_ISOLATED").is_some(),
            "TMPDIR is process-global; run this case in an isolated child"
        );
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("ro");
        std::fs::create_dir(&dir).unwrap();
        let mut permissions = std::fs::metadata(&dir).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o500);
        std::fs::set_permissions(&dir, permissions).unwrap();
        let previous = std::env::var_os("TMPDIR");
        std::env::set_var("TMPDIR", &dir);
        ReadonlyTemp {
            _root: root,
            previous,
        }
    }
}

#[cfg(all(test, unix))]
struct RuntimePathEnv;

#[cfg(all(test, unix))]
impl RuntimePathEnv {
    fn point_at(path: &std::path::Path) -> RuntimePathEnv {
        assert!(
            std::env::var_os("ELASTOS_TEST_ISOLATED").is_some(),
            "ELASTOS_* is process-global; run this case in an isolated child"
        );
        for key in [
            "ELASTOS_BIN",
            "ELASTOS_RUNTIME_BINARY",
            "ELASTOS_RUNTIME_PATH",
        ] {
            std::env::set_var(key, path);
        }
        RuntimePathEnv
    }
}

#[cfg(all(test, unix))]
impl Drop for RuntimePathEnv {
    fn drop(&mut self) {
        for key in [
            "ELASTOS_BIN",
            "ELASTOS_RUNTIME_BINARY",
            "ELASTOS_RUNTIME_PATH",
        ] {
            std::env::remove_var(key);
        }
    }
}

#[cfg(all(test, unix))]
impl Drop for ReadonlyTemp {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var("TMPDIR", value),
            None => std::env::remove_var("TMPDIR"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    /// Linux runs no file that a program still has open for writing, and a child
    /// that is just being started has everything open that Home has. A helper
    /// with programs beside it runs from copies that are written for its start,
    /// so no other helper may start meanwhile.
    #[test]
    fn a_helper_that_runs_from_written_copies_starts_alone() {
        let start = include_str!("server_infra.rs");
        let (before, after) = start.split_once("    tokio::join!(\n").unwrap();
        let (side_by_side, after) = after.split_once("    );\n").unwrap();
        assert!(side_by_side.contains("        object,\n"));
        let mut alone = Vec::new();
        for (helper, _) in PROVIDER_HOST_TOOLS {
            // The tunnel helper is not started with the others.
            let Some(at) = before.find(&format!("start_part(\"{helper}\"")) else {
                continue;
            };
            let part = before[..at].rsplit_once("\n    let ").unwrap().1;
            let part = part.split_once(" = ").unwrap().0;
            assert!(!side_by_side.contains(&format!("{part},")), "{helper}");
            assert!(
                after.contains(&format!("\n    {part}.await;\n"))
                    || after.starts_with(&format!("    {part}.await;\n")),
                "{helper}"
            );
            alone.push(helper);
        }
        assert_eq!(alone, ["ipfs-provider"]);
        // Nobody waits for the media helper. It waits for the end of all others,
        // after it is prepared and before its copies are written.
        let own = "    let (_others_start, others_started) = tokio::sync::oneshot::channel";
        assert_eq!(before.matches(own).count(), 1);
        assert!(!start.contains("drop(_others_start)") && !start.contains("_others_start.send("));
        let media = start.split_once("async fn register_installed_home_media(");
        let (media, _) = media.unwrap().1.split_once("\n}\n").unwrap();
        let steps = [
            "prepare_installed_home_media(",
            "others_started.await;",
            "::spawn_media(",
        ];
        let steps = steps.map(|step| media.find(step).unwrap_or_else(|| panic!("{step}")));
        assert!(steps.is_sorted(), "{steps:?}");
    }

    fn current_platform() -> &'static str {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => "linux-amd64",
            ("linux", "aarch64") => "linux-arm64",
            ("macos", "aarch64") => "darwin-arm64",
            (os, arch) => panic!("unsupported test platform {os}-{arch}"),
        }
    }

    fn write_components_manifest(
        data_dir: &Path,
        name: &str,
        checksum: &str,
        runtime: Option<serde_json::Value>,
    ) {
        let mut component = serde_json::json!({
            "install_path": format!("bin/{name}"),
            "platforms": {
                current_platform(): {
                    "checksum": checksum,
                    "install_path": format!("bin/{name}")
                }
            }
        });
        if let Some(runtime) = runtime {
            component["provider_runtime"] = runtime;
        }
        std::fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "external": {
                    name: component
                },
                "capsules": {},
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();
    }

    fn native_runtime(provides: &str) -> serde_json::Value {
        serde_json::json!({
            "role": "provider",
            "substrate": "native",
            "runtime_abi": "elastos.provider-stdio/v1",
            "execution": "native-provider",
            "provides": provides
        })
    }
    #[cfg(unix)]
    #[test]
    fn resolve_verified_native_provider_binary_rejects_unstamped_external_binary() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        let external_dir = temp.path().join("external-bin");
        std::fs::create_dir_all(&external_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::write(external_dir.join("did-provider"), b"external-only").unwrap();
        write_components_manifest(
            &data_dir,
            "did-provider",
            "sha256:1111111111111111111111111111111111111111111111111111111111111111",
            Some(native_runtime("elastos://did/*")),
        );

        let result =
            resolve_verified_native_provider_binary_with_data_dir(&data_dir, "did-provider")
                .unwrap();

        assert!(result.is_none());
    }

    #[test]
    fn resolve_verified_native_provider_binary_returns_none_when_manifest_is_missing() {
        let temp = tempfile::tempdir().unwrap();

        let result =
            resolve_verified_native_provider_binary_with_data_dir(temp.path(), "did-provider")
                .unwrap();

        assert!(result.is_none());
    }
    #[cfg(unix)]
    #[test]
    fn resolve_verified_native_provider_binary_rejects_missing_runtime_contract() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path();
        let bin_dir = data_dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::write(bin_dir.join("did-provider"), b"binary").unwrap();
        write_components_manifest(
            data_dir,
            "did-provider",
            "sha256:1111111111111111111111111111111111111111111111111111111111111111",
            None,
        );

        let error = resolve_verified_native_provider_binary_with_data_dir(data_dir, "did-provider")
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("missing provider runtime metadata"));
    }

    #[test]
    fn resolve_verified_native_provider_binary_rejects_malformed_manifest() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path();
        std::fs::write(data_dir.join("components.json"), b"{not-json").unwrap();

        let error = resolve_verified_native_provider_binary_with_data_dir(data_dir, "did-provider")
            .unwrap_err();
        assert!(error.to_string().contains("invalid"));
        assert!(error.to_string().contains("components.json"));
    }
    #[cfg(unix)]
    #[test]
    fn resolve_verified_native_provider_binary_rejects_noncanonical_install_path() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path();
        std::fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "external": {
                    "did-provider": {
                        "install_path": "capsules/did-provider",
                        "provider_runtime": native_runtime("elastos://did/*"),
                        "platforms": {
                            current_platform(): {
                                "checksum": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
                                "install_path": "capsules/did-provider"
                            }
                        }
                    }
                },
                "capsules": {},
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();

        let error = resolve_verified_native_provider_binary_with_data_dir(data_dir, "did-provider")
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("native provider install_path must be 'bin/did-provider'"));
    }
    #[cfg(unix)]
    #[test]
    fn resolve_verified_native_provider_binary_rejects_checksum_mismatch() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path();
        let bin_dir = data_dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::write(bin_dir.join("did-provider"), b"binary").unwrap();
        write_components_manifest(
            data_dir,
            "did-provider",
            "sha256:1111111111111111111111111111111111111111111111111111111111111111",
            Some(native_runtime("elastos://did/*")),
        );

        let error = resolve_verified_native_provider_binary_with_data_dir(data_dir, "did-provider")
            .unwrap_err();
        assert!(error.to_string().contains("failed checksum verification"));
    }
    #[cfg(unix)]
    #[test]
    fn resolve_verified_native_provider_binary_accepts_stamped_installed_binary() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path();
        let bin_dir = data_dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let bytes = b"binary";
        let path = bin_dir.join("did-provider");
        std::fs::write(&path, bytes).unwrap();
        let checksum = format!("sha256:{}", hex::encode(sha2::Sha256::digest(bytes)));
        write_components_manifest(
            data_dir,
            "did-provider",
            &checksum,
            Some(native_runtime("elastos://did/*")),
        );

        let resolved =
            resolve_verified_native_provider_binary_with_data_dir(data_dir, "did-provider")
                .unwrap();
        assert_eq!(resolved.as_deref(), Some(path.as_path()));
    }
    #[cfg(unix)]
    #[test]
    fn subordinate_runtime_accepts_only_verified_provider_from_parent_bin() {
        let temp = tempfile::tempdir().unwrap();
        let parent_data_dir = temp.path().join("parent");
        let child_data_dir = temp.path().join("child");
        let parent_bin_dir = parent_data_dir.join("bin");
        std::fs::create_dir_all(&parent_bin_dir).unwrap();
        std::fs::create_dir_all(&child_data_dir).unwrap();
        let bytes = b"object-provider-binary";
        let path = parent_bin_dir.join("object-provider");
        std::fs::write(&path, bytes).unwrap();
        let checksum = format!("sha256:{}", hex::encode(sha2::Sha256::digest(bytes)));
        for data_dir in [&parent_data_dir, &child_data_dir] {
            write_components_manifest(
                data_dir,
                "object-provider",
                &checksum,
                Some(native_runtime("elastos://storage/*")),
            );
        }
        let resolved = resolve_verified_native_provider_binary_with_bin_dir(
            &child_data_dir,
            "object-provider",
            Some(&parent_bin_dir),
        )
        .unwrap();
        assert_eq!(resolved.as_deref(), Some(path.as_path()));

        let child_path = child_data_dir.join("bin/object-provider");
        std::fs::create_dir_all(child_path.parent().unwrap()).unwrap();
        std::fs::write(&child_path, bytes).unwrap();
        let empty_parent_bin = temp.path().join("empty-parent/bin");
        std::fs::create_dir_all(&empty_parent_bin).unwrap();
        assert!(resolve_verified_native_provider_binary_with_bin_dir(
            &child_data_dir,
            "object-provider",
            Some(&empty_parent_bin),
        )
        .unwrap()
        .is_none());

        write_components_manifest(
            &child_data_dir,
            "object-provider",
            "sha256:1111111111111111111111111111111111111111111111111111111111111111",
            Some(native_runtime("elastos://storage/*")),
        );
        let error = resolve_verified_native_provider_binary_with_bin_dir(
            &child_data_dir,
            "object-provider",
            Some(&parent_bin_dir),
        )
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("selected binary checksum differs"));

        write_components_manifest(&child_data_dir, "object-provider", &checksum, None);
        assert!(resolve_verified_native_provider_binary_with_bin_dir(
            &child_data_dir,
            "object-provider",
            Some(&parent_bin_dir),
        )
        .is_err());

        write_components_manifest(
            &child_data_dir,
            "object-provider",
            &checksum,
            Some(native_runtime("elastos://storage/*")),
        );
        std::fs::write(&path, b"wrong-binary").unwrap();
        assert!(resolve_verified_native_provider_binary_with_bin_dir(
            &child_data_dir,
            "object-provider",
            Some(&parent_bin_dir),
        )
        .is_err());
    }

    // The custody harness is signed only inside the Linux custody-host image
    // (deploy/custody-host/Dockerfile), where OpenSSL 3 is present; a stock Mac
    // ships LibreSSL, so this proof runs where the harness runs.
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn harness_release_admits_records_and_refuses_a_resigned_pre_records_release() {
        use elastos_common::test_process::TestCommand as _;
        use std::os::unix::fs::PermissionsExt;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .canonicalize()
            .unwrap();
        let temp = tempfile::tempdir_in(&root).unwrap();
        let data = temp.path().join("data");
        std::fs::create_dir_all(data.join("bin")).unwrap();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        for name in ["elastos", "chain-provider"] {
            let path = data.join("bin").join(name);
            std::fs::write(&path, format!("{name} fixture bytes")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("components.json")).unwrap()).unwrap();
        manifest["profiles"]["custody-host"] =
            serde_json::json!({"components": ["chain-provider"]});
        std::fs::write(
            data.join("components.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::set_permissions(
            data.join("components.json"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let script = root.join("deploy/custody-host/sign-harness-release.py");
        let sign = |remove_records: bool| {
            let mut command = std::process::Command::new("python3");
            command.arg("-I").env("TMPDIR", temp.path());
            if remove_records {
                // Re-sign release, head and source pin, so admission reaches the named refusal.
                command.args([
                    "-c",
                    r#"import runpy, sys
ns = runpy.run_path(sys.argv[1])
original = ns['Publisher'].envelope
def envelope(self, payload, domain):
    if domain == 'elastos.release.v1':
        payload.pop('capsule_records', None)
        payload.pop('capsule_records_v2', None)
    return original(self, payload, domain)
ns['Publisher'].envelope = envelope
sys.argv = sys.argv[1:]
ns['main']()
"#,
                ]);
            }
            let output = command
                .arg(&script)
                .arg("--data-root")
                .arg(&data)
                .arg("--platform")
                .arg(crate::update::detect_release_platform())
                .args(["--version", "9.8.7"])
                .test_output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        sign(false);
        let path = data.join("bin/chain-provider");
        let admitted = AdmittedProvider::admit_path(&data, "chain-provider", &path)
            .expect("the harness release must carry signed capsule records")
            .expect("installed provider");
        assert!(admitted.signer_did().is_some_and(|did| !did.is_empty()));
        sign(true);
        let error = AdmittedProvider::admit_path(&data, "chain-provider", &path)
            .err()
            .expect("pre-records release refused");
        assert!(
            error
                .downcast_ref::<crate::capsule_record::UpdateRequired>()
                .is_some(),
            "{error:#}"
        );
        assert_eq!(
            error.to_string(),
            "update required: this Home's release predates signed capsule records"
        );
    }

    /// A Home whose `did-provider` row, binary and manifest all verify.
    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        let bin_dir = data_dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let bytes = b"did-provider-binary";
        let path = bin_dir.join("did-provider");
        std::fs::write(&path, bytes).unwrap();
        let checksum = format!("sha256:{}", hex::encode(sha2::Sha256::digest(bytes)));
        write_components_manifest(
            &data_dir,
            "did-provider",
            &checksum,
            Some(native_runtime("elastos://did/*")),
        );
        write_manifest(&data_dir, "did-provider", "did-provider", "elastos://did/*");
        (temp, data_dir, path)
    }

    fn write_manifest(data_dir: &Path, dir_key: &str, name: &str, provides: &str) {
        let text = format!(
            r#"{{"schema":"elastos.capsule/v1","version":"0.2.0","name":"{name}","role":"provider",
"type":"microvm","entrypoint":"rootfs.ext4","provides":"{provides}","authority":{{"reason":"test",
"capabilities":[{{"resource":"{provides}","actions":["read"],"operations":["read"]}}],
"audit_events":["test.read"],"rights":[{{"id":"storage","rules":["(allow file-read* (subpath (param \"STORAGE_ROOT\")))"]}}]}}}}"#
        );
        let dir = data_dir.join("capsules").join(dir_key);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("capsule.json"), text).unwrap();
    }

    fn admit(
        data_dir: &Path,
        signers: &BTreeMap<String, String>,
    ) -> anyhow::Result<Option<AdmittedProvider>> {
        AdmittedProvider::admit_with_bin_dir(data_dir, "did-provider", None, signers)
    }
    #[cfg(unix)]
    /// R1 ADMIT.
    #[test]
    fn admit_returns_the_verified_row_and_the_manifest_authority() {
        let (_temp, data_dir, path) = fixture();
        let admitted = admit(&data_dir, &BTreeMap::new()).unwrap().expect("admits");
        assert_eq!(admitted.key(), "did-provider");
        assert_eq!(admitted.path(), path);
        let expected = format!(
            "sha256:{}",
            hex::encode(sha2::Sha256::digest(b"did-provider-binary"))
        );
        assert_eq!(admitted.checksum(), expected);
        assert_eq!(admitted.authority().rights.len(), 1);
        assert_eq!(admitted.authority().rights[0].id, "storage");
    }
    #[cfg(unix)]
    /// R2 ADMIT-MISMATCH.
    #[test]
    fn admit_refuses_a_manifest_that_is_not_the_rows_component() {
        let (_temp, data_dir, _path) = fixture();
        write_manifest(
            &data_dir,
            "did-provider",
            "wallet-provider",
            "elastos://did/*",
        );
        let error = admit(&data_dir, &BTreeMap::new()).err().expect("refused");
        assert!(
            error.to_string().contains("names 'wallet-provider'"),
            "{error}"
        );

        write_manifest(
            &data_dir,
            "did-provider",
            "did-provider",
            "elastos://wallet/meta/status",
        );
        let error = admit(&data_dir, &BTreeMap::new()).err().expect("refused");
        assert!(
            error.to_string().contains("elastos://wallet/meta/status")
                && error.to_string().contains("'elastos://did/*'"),
            "{error}"
        );
    }
    #[cfg(unix)]
    /// R3 ADMIT-NO-MANIFEST: a resolved row without its manifest is a refusal,
    /// not `Ok(None)`.
    #[test]
    fn admit_refuses_a_resolved_row_without_its_manifest() {
        let (_temp, data_dir, _path) = fixture();
        std::fs::remove_file(data_dir.join("capsules/did-provider/capsule.json")).unwrap();
        let error = admit(&data_dir, &BTreeMap::new()).err().expect("refused");
        assert!(error.to_string().contains("capsule.json"), "{error}");
    }

    #[cfg(unix)]
    fn helper_home(key: &str, provides: &str) -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        let bin_dir = data_dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let bytes = format!("{key}-binary").into_bytes();
        let path = bin_dir.join(key);
        std::fs::write(&path, &bytes).unwrap();
        let checksum = format!("sha256:{}", hex::encode(sha2::Sha256::digest(&bytes)));
        write_components_manifest(&data_dir, key, &checksum, Some(native_runtime(provides)));
        (temp, data_dir)
    }

    #[cfg(unix)]
    fn capture_warn<T>(body: impl FnOnce() -> T) -> (T, String) {
        use std::io::Write;
        use std::sync::{Arc, Mutex};

        #[derive(Clone)]
        struct WarningWriter(Arc<Mutex<Vec<u8>>>);

        impl Write for WarningWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let log = Arc::new(Mutex::new(Vec::new()));
        let writer = WarningWriter(log.clone());
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .with_writer(move || writer.clone())
            .finish();
        let _guard = crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber);
        let value = body();
        let text = String::from_utf8(log.lock().unwrap().clone()).unwrap();
        (value, text)
    }

    #[cfg(unix)]
    #[test]
    fn ns1_native_admission_accepts_only_the_same_service_across_upgrade() {
        let (_temp, data) = helper_home("object-provider", "elastos://object/*");
        let admitted =
            AdmittedProvider::admit_with_bin_dir(&data, "object-provider", None, &BTreeMap::new());
        assert!(admitted.unwrap().is_some());
        let key = "did-provider";
        let (_temp, data) = helper_home(key, "localhost://did/*");
        write_manifest(&data, key, key, "elastos://did/*");
        assert!(admit(&data, &BTreeMap::new()).unwrap().is_some());
        write_manifest(&data, key, key, "elastos://did/other");
        let error = admit(&data, &BTreeMap::new()).err().expect("refused");
        assert_eq!(error.to_string(), "cannot admit 'did-provider': manifest provides Some(\"elastos://did/other\"), the row provides 'localhost://did/*'");
    }

    #[cfg(unix)]
    /// Localhost, object, and chain admit from the manifest in the binary.
    /// model-provider is covered by the dedicated test below.
    #[test]
    fn embedded_helpers_admit_when_no_capsule_file_exists() {
        for (key, raw) in [
            (
                "localhost-provider",
                include_str!("../../../capsules/localhost-provider/capsule.json"),
            ),
            (
                "object-provider",
                include_str!("../../../../capsules/object-provider/capsule.json"),
            ),
            (
                "chain-provider",
                include_str!("../../../../capsules/chain-provider/capsule.json"),
            ),
        ] {
            let manifest: CapsuleManifest = serde_json::from_str(raw).unwrap();
            let provides = manifest.provides.clone().unwrap();
            let (_temp, data_dir) = helper_home(key, &provides);
            let manifest_path = data_dir.join("capsules").join(key).join("capsule.json");
            assert!(!manifest_path.exists(), "{key}");
            let (admitted, log) = capture_warn(|| {
                AdmittedProvider::admit_with_bin_dir(&data_dir, key, None, &BTreeMap::new())
                    .unwrap()
            });
            assert_eq!(
                admitted.unwrap().authority(),
                manifest.authority.as_ref().unwrap(),
                "{key}"
            );
            assert!(log.is_empty(), "{key} logged about a missing file: {log}");
        }
    }

    #[cfg(unix)]
    /// A different file in the data directory is not authority and does not stop admission.
    #[test]
    fn a_tampered_helper_manifest_on_disk_changes_nothing() {
        let raw = include_str!("../../../capsules/localhost-provider/capsule.json");
        let manifest: CapsuleManifest = serde_json::from_str(raw).unwrap();
        let (_temp, data_dir) =
            helper_home("localhost-provider", manifest.provides.as_deref().unwrap());
        let path = data_dir.join("capsules/localhost-provider/capsule.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"{\"name\":\"wider-than-the-binary\"}\n").unwrap();
        let (admitted, log) = capture_warn(|| {
            AdmittedProvider::admit_with_bin_dir(
                &data_dir,
                "localhost-provider",
                None,
                &BTreeMap::new(),
            )
            .unwrap()
        });
        assert_eq!(
            admitted.unwrap().authority(),
            manifest.authority.as_ref().unwrap()
        );
        assert!(
            log.contains("differs from the signed binary") && log.contains("ignoring"),
            "{log}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_helper_manifest_on_disk_is_ignored() {
        let raw = include_str!("../../../../capsules/object-provider/capsule.json");
        let manifest: CapsuleManifest = serde_json::from_str(raw).unwrap();
        let (_temp, data_dir) =
            helper_home("object-provider", manifest.provides.as_deref().unwrap());
        let dir = data_dir.join("capsules/object-provider");
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.join("capsule.json")).unwrap();
        let (admitted, log) = capture_warn(|| {
            AdmittedProvider::admit_with_bin_dir(
                &data_dir,
                "object-provider",
                None,
                &BTreeMap::new(),
            )
            .unwrap()
        });
        assert_eq!(
            admitted.unwrap().authority(),
            manifest.authority.as_ref().unwrap()
        );
        assert!(
            log.contains("is ignored") && log.contains("signed binary is the authority"),
            "{log}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_equal_helper_manifest_on_disk_is_silent() {
        let raw = include_str!("../../../../capsules/chain-provider/capsule.json");
        let manifest: CapsuleManifest = serde_json::from_str(raw).unwrap();
        let (_temp, data_dir) =
            helper_home("chain-provider", manifest.provides.as_deref().unwrap());
        let path = data_dir.join("capsules/chain-provider/capsule.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, raw.as_bytes()).unwrap();
        let (admitted, log) = capture_warn(|| {
            AdmittedProvider::admit_with_bin_dir(
                &data_dir,
                "chain-provider",
                None,
                &BTreeMap::new(),
            )
            .unwrap()
        });
        assert_eq!(
            admitted.unwrap().authority(),
            manifest.authority.as_ref().unwrap()
        );
        assert!(log.is_empty(), "{log}");
    }

    #[cfg(unix)]
    #[test]
    fn an_uninstalled_chain_or_object_helper_is_absent() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::write(
            data_dir.join("components.json"),
            br#"{"external":{},"capsules":{},"profiles":{}}"#,
        )
        .unwrap();
        for key in ["chain-provider", "object-provider"] {
            let admitted =
                AdmittedProvider::admit_with_bin_dir(&data_dir, key, None, &BTreeMap::new())
                    .unwrap();
            assert!(admitted.is_none(), "{key}");
        }
    }

    #[cfg(unix)]
    /// model-provider authority (rights and engine_rights) comes from the
    /// signed binary. A missing or tampered on-disk capsule.json cannot widen
    /// or replace it.
    #[test]
    fn model_provider_admits_embedded_authority_when_on_disk_manifest_is_missing_or_tampered() {
        let raw = include_str!("../../../../capsules/model-provider/capsule.json");
        let manifest: CapsuleManifest = serde_json::from_str(raw).unwrap();
        let expected = manifest.authority.as_ref().unwrap();
        assert!(
            !expected.engine_rights.is_empty(),
            "compiled-in model-provider authority must declare engine_rights"
        );
        let (_temp, data_dir) =
            helper_home("model-provider", manifest.provides.as_deref().unwrap());
        let path = data_dir.join("capsules/model-provider/capsule.json");
        assert!(!path.exists());

        let (admitted, log) = capture_warn(|| {
            AdmittedProvider::admit_with_bin_dir(
                &data_dir,
                "model-provider",
                None,
                &BTreeMap::new(),
            )
            .unwrap()
        });
        let authority = admitted.unwrap().authority().clone();
        assert_eq!(&authority, expected);
        assert_eq!(authority.engine_rights, expected.engine_rights);
        assert!(log.is_empty(), "missing file must be silent: {log}");

        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, raw.as_bytes()).unwrap();
        let (admitted, log) = capture_warn(|| {
            AdmittedProvider::admit_with_bin_dir(
                &data_dir,
                "model-provider",
                None,
                &BTreeMap::new(),
            )
            .unwrap()
        });
        assert_eq!(admitted.unwrap().authority(), expected);
        assert!(log.is_empty(), "equal file must be silent: {log}");

        let mut tampered: serde_json::Value = serde_json::from_str(raw).unwrap();
        tampered["permissions"]["confinement"]["engine_rights"][0]["rules"][0] =
            serde_json::json!("(allow process-exec (literal (param \"ENGINE_COPY_TAMPERED\")))");
        std::fs::write(&path, serde_json::to_vec_pretty(&tampered).unwrap()).unwrap();
        let parsed: CapsuleManifest = serde_json::from_slice(&std::fs::read(&path).unwrap())
            .expect(
                "tampered fixture must stay parseable so the test is not an empty-rights refusal",
            );
        assert_eq!(
            parsed.authority.as_ref().unwrap().rights,
            expected.rights,
            "tamper keeps provider rights and changes only engine_rights"
        );
        assert_ne!(
            parsed.authority.as_ref().unwrap().engine_rights,
            expected.engine_rights
        );
        let (admitted, log) = capture_warn(|| {
            AdmittedProvider::admit_with_bin_dir(
                &data_dir,
                "model-provider",
                None,
                &BTreeMap::new(),
            )
            .unwrap()
        });
        assert_eq!(admitted.unwrap().authority(), expected);
        assert!(
            log.contains("differs from the signed binary") && log.contains("ignoring"),
            "{log}"
        );

        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", &path).unwrap();
        let (admitted, log) = capture_warn(|| {
            AdmittedProvider::admit_with_bin_dir(
                &data_dir,
                "model-provider",
                None,
                &BTreeMap::new(),
            )
            .unwrap()
        });
        assert_eq!(admitted.unwrap().authority(), expected);
        assert!(
            log.contains("is ignored") && log.contains("signed binary is the authority"),
            "{log}"
        );
    }

    #[cfg(unix)]
    /// The gateway owns model startup even when a managed child has a
    /// complete local manifest and can read the signed authority.
    #[test]
    fn subordinate_runtime_leaves_model_provider_start_to_the_gateway() {
        if !run_isolated(
            "binaries::tests::subordinate_runtime_leaves_model_provider_start_to_the_gateway",
        ) {
            return;
        }
        struct RestoreEnv {
            key: &'static str,
            previous: Option<std::ffi::OsString>,
        }
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                match self.previous.take() {
                    Some(value) => std::env::set_var(self.key, value),
                    None => std::env::remove_var(self.key),
                }
            }
        }

        let raw = include_str!("../../../../capsules/model-provider/capsule.json");
        let manifest: CapsuleManifest = serde_json::from_str(raw).unwrap();
        let (_temp, data_dir) =
            helper_home("model-provider", manifest.provides.as_deref().unwrap());
        let localhost_raw = include_str!("../../../capsules/localhost-provider/capsule.json");
        let localhost_manifest: CapsuleManifest = serde_json::from_str(localhost_raw).unwrap();
        let localhost_bytes = b"localhost-provider-binary";
        std::fs::write(data_dir.join("bin/localhost-provider"), localhost_bytes).unwrap();
        let localhost_checksum = format!(
            "sha256:{}",
            hex::encode(sha2::Sha256::digest(localhost_bytes))
        );
        let mut components: serde_json::Value =
            serde_json::from_slice(&std::fs::read(data_dir.join("components.json")).unwrap())
                .unwrap();
        components["external"]["localhost-provider"] = serde_json::json!({
            "install_path": "bin/localhost-provider",
            "platforms": {
                current_platform(): {
                    "checksum": localhost_checksum,
                    "install_path": "bin/localhost-provider"
                }
            },
            "provider_runtime": native_runtime(
                localhost_manifest.provides.as_deref().unwrap()
            )
        });
        std::fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec_pretty(&components).unwrap(),
        )
        .unwrap();

        let _restore_subordinate = RestoreEnv {
            key: "ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST",
            previous: std::env::var_os("ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST"),
        };
        let _restore_bin_dir = RestoreEnv {
            key: "ELASTOS_CAPSULE_BIN_DIR",
            previous: std::env::var_os("ELASTOS_CAPSULE_BIN_DIR"),
        };
        std::env::remove_var("ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST");
        std::env::remove_var("ELASTOS_CAPSULE_BIN_DIR");
        let owner =
            resolve_verified_native_provider_binary_with_data_dir(&data_dir, "model-provider")
                .unwrap();
        assert!(
            owner.is_some(),
            "the gateway owner still selects the installed model-provider"
        );
        let admitted = AdmittedProvider::admit_with_bin_dir(
            &data_dir,
            "model-provider",
            None,
            &BTreeMap::new(),
        )
        .unwrap();
        assert!(
            admitted.is_some(),
            "admission stays available so the signed authority can still be read"
        );

        std::env::set_var("ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST", "1");
        let child =
            resolve_verified_native_provider_binary_with_data_dir(&data_dir, "model-provider")
                .unwrap();
        let child_localhost =
            resolve_verified_native_provider_binary_with_data_dir(&data_dir, "localhost-provider")
                .unwrap();
        let child_admit = AdmittedProvider::admit_with_bin_dir(
            &data_dir,
            "model-provider",
            None,
            &BTreeMap::new(),
        )
        .unwrap();
        assert!(
            child.is_none(),
            "a managed child must leave model-provider to the gateway"
        );
        assert!(
            child_admit.is_some(),
            "the child may still admit the signed authority"
        );
        assert!(
            child_localhost.is_some(),
            "the child still selects localhost-provider"
        );

        // A case-insensitive skip would hide the normal release-name refusal.
        for name in ["Model-Provider", "MODEL-PROVIDER", "modelProvider"] {
            let (_home, other) = helper_home(name, manifest.provides.as_deref().unwrap());
            let error =
                resolve_verified_native_provider_binary_with_data_dir(&other, name).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("release name {name:?} is refused")),
                "{error}"
            );
        }
        let plural = "model-providers";
        let (_home, other) = helper_home(plural, manifest.provides.as_deref().unwrap());
        assert_eq!(
            resolve_verified_native_provider_binary_with_data_dir(&other, plural).unwrap(),
            Some(other.join("bin").join(plural))
        );

        // Managed children copy the component rows and share the gateway's bin directory.
        std::env::set_var("ELASTOS_CAPSULE_BIN_DIR", data_dir.join("bin"));
        let child_dir = data_dir.join("child");
        let path = child_dir.join("capsules/model-provider/capsule.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::copy(
            data_dir.join("components.json"),
            child_dir.join("components.json"),
        )
        .unwrap();
        assert_eq!(
            resolve_verified_native_provider_binary_with_data_dir(&child_dir, "localhost-provider")
                .unwrap(),
            Some(data_dir.join("bin/localhost-provider"))
        );
        for (case, contents) in [
            ("valid", raw),
            ("tampered", r#"{"permissions":{}}"#),
            ("invalid", "{"),
            ("empty", ""),
        ] {
            std::fs::write(&path, contents).unwrap();
            assert_eq!(
                resolve_verified_native_provider_binary_with_data_dir(&child_dir, "model-provider")
                    .unwrap(),
                None,
                "the gateway owns model startup (child manifest: {case})"
            );
        }

        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", &path).unwrap();
        let child_symlink =
            resolve_verified_native_provider_binary_with_data_dir(&child_dir, "model-provider")
                .unwrap();
        assert!(
            child_symlink.is_none(),
            "a managed child with an unreadable capsule.json leaves model-provider to the gateway"
        );

        std::fs::write(child_dir.join("components.json"), "{").unwrap();
        assert_eq!(
            resolve_verified_native_provider_binary_with_data_dir(&child_dir, "model-provider")
                .unwrap(),
            None,
            "the child skips model startup before reading component rows"
        );
        // Every other key still reaches the component parser, even on a bad file.
        for name in [
            "model-provider?query",
            "model-provider#part",
            "",
            ".",
            "..",
            "./model-provider",
            "dir/../model-provider",
            "[::1]",
            "Model name: 🏠",
        ] {
            let error = resolve_verified_native_provider_binary_with_data_dir(&child_dir, name)
                .unwrap_err();
            assert!(
                error.to_string().starts_with(&format!(
                    "cannot resolve native provider '{name}': invalid "
                )),
                "{error}"
            );
        }
    }

    #[cfg(unix)]
    /// R4 ADMIT-BAD-CHECKSUM stays the resolver's row.
    #[test]
    fn admit_refuses_bytes_that_differ_from_the_row() {
        let (_temp, data_dir, path) = fixture();
        std::fs::write(&path, b"tampered").unwrap();
        let error = admit(&data_dir, &BTreeMap::new()).err().expect("refused");
        assert!(
            error.to_string().contains("failed checksum verification"),
            "{error}"
        );
    }
    #[cfg(unix)]
    /// R5 SIGNER.
    #[test]
    fn admit_reports_the_signer_of_the_rows_record() {
        let (_temp, data_dir, _path) = fixture();
        let mut signers = BTreeMap::new();
        signers.insert("did-provider".to_string(), "did:key:zTest".to_string());
        assert_eq!(
            admit(&data_dir, &signers).unwrap().unwrap().signer_did(),
            Some("did:key:zTest")
        );
        assert_eq!(
            admit(&data_dir, &BTreeMap::new())
                .unwrap()
                .unwrap()
                .signer_did(),
            None
        );
    }

    /// R6 ONLY-MAKER. Needles are built from parts so this file's own text
    /// never matches them; whitespace is removed before matching.
    #[test]
    fn admitted_provider_has_one_maker_in_binaries_and_no_other_route() {
        let squash = |text: &str| text.split_whitespace().collect::<String>();
        let type_open = ["Admitted", "Provider{"].concat();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut sites = BTreeMap::new();
        let mut dirs = vec![root.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for path in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    let n = squash(&std::fs::read_to_string(&path).unwrap())
                        .matches(&type_open)
                        .count();
                    if n > 0 {
                        sites.insert(path.strip_prefix(root).unwrap().to_owned(), n);
                    }
                }
            }
        }
        // The struct head and the impl head; any other site is a second literal.
        assert_eq!(sites, BTreeMap::from([("src/binaries.rs".into(), 2)]));

        let source = include_str!("binaries.rs").replace("\r\n", "\n");
        let struct_head = ["struct Admitted", "Provider {"].concat();
        let impl_head = ["impl Admitted", "Provider {"].concat();
        assert_eq!(source.matches(&struct_head).count(), 1);
        assert_eq!(source.matches(&impl_head).count(), 1);
        assert!(!source.contains(&["for ", "Admitted", "Provider"].concat()));
        let at = source.find(&struct_head).unwrap();
        // Everything between the previous item's closing brace and the head.
        let header = &source[source[..at].rfind("\n}\n").unwrap() + 3..at];
        let header_code: Vec<_> = header
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with("//"))
            .collect();
        assert_eq!(header_code, ["pub"]);
        let body = &source[at..][..source[at..].find("\n}\n").unwrap()];
        assert!(!body.contains("pub"), "{body}");

        let production = &source[..source.find("#[cfg(test)]\nmod tests").unwrap()];
        let code: String = production
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .map(|line| format!("{line}\n"))
            .collect();
        let type_name = ["Admitted", "Provider"].concat();
        // The two heads; an alias or a free function over the type adds one.
        assert_eq!(code.matches(&type_name).count(), 2);
        let maker_name = ["admit_with", "_bin_dir"].concat();
        // The maker stays private and has two callers, `admit` and `admit_path`.
        let maker_line = format!("\n    fn {maker_name}(\n");
        assert_eq!(code.matches(&maker_line).count(), 1);
        assert_eq!(code.matches(&maker_name).count(), 3);
        for name in ["admit", "admit_path"] {
            let at = code.find(&format!("fn {name}(")).unwrap();
            let body = &code[at..][..code[at..].find("\n    }\n").unwrap()];
            assert!(
                body.contains(&format!("Self::{maker_name}(")),
                "{name} must call the maker"
            );
        }
        // No `mut self`, `&mut self` or `&mut Self`: nothing changes a made value.
        let impl_at = code.find(&impl_head).unwrap();
        let impl_block = &code[impl_at..][..code[impl_at..].find("\n}\n").unwrap()];
        assert!(!impl_block.contains("mut"), "{impl_block}");
        for accessor in ["admit", "admit_path", "key", "path", "authority"] {
            assert!(impl_block.contains(&format!("pub fn {accessor}(")));
        }
        for accessor in ["checksum", "signer_did"] {
            assert!(impl_block.contains(&format!("pub(crate) fn {accessor}(")));
        }

        let self_open = ["Self", "{"].concat();
        let maker = source.find("fn admit_with_bin_dir(").unwrap();
        let end = maker + source[maker..].find("\n    }\n").unwrap();
        assert_eq!(squash(&source[maker..end]).matches(&self_open).count(), 1);
        let outside = squash(&[&source[..maker], &source[end..]].concat());
        assert_eq!(
            outside.matches(&self_open).count(),
            0,
            "a Self literal outside the maker"
        );
    }
    #[cfg(unix)]
    #[test]
    fn admit_path_refuses_a_mismatched_file_name() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("not-chain-provider");
        std::fs::write(&path, b"x").unwrap();
        let err = AdmittedProvider::admit_path(temp.path(), "chain-provider", &path)
            .err()
            .expect("refused");
        assert!(err.to_string().contains("refused by name"), "{err}");
    }

    #[cfg(unix)]
    /// R7 VALIDATE: a manifest that `validate()` refuses is not admitted.
    #[test]
    fn admit_refuses_a_manifest_that_does_not_validate() {
        let (_temp, data_dir, _path) = fixture();
        let path = data_dir.join("capsules/did-provider/capsule.json");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("\"rootfs.ext4\"", "\"../rootfs.ext4\"")).unwrap();
        let error = admit(&data_dir, &BTreeMap::new()).err().expect("refused");
        assert!(error.to_string().contains("path traversal"), "{error}");
    }
    #[cfg(unix)]
    /// R8 SIGNER-READ: a Home whose signed release cannot be read is refused.
    #[test]
    fn admit_refuses_a_home_whose_release_cannot_be_read() {
        let (_temp, data_dir, _path) = fixture();
        std::fs::write(data_dir.join("installation"), b"").unwrap();
        let error = AdmittedProvider::admit(&data_dir, "did-provider")
            .err()
            .expect("refused");
        assert!(
            error.to_string().contains("No trusted source configured"),
            "{error}"
        );
    }

    #[cfg(unix)]
    fn admit_fixture_runtime(data_dir: &Path, exe: &Path) -> anyhow::Result<AdmittedRuntime> {
        admit_runtime(
            data_dir,
            || Ok(crate::installed_release::file_digest(exe)?.0),
            || Ok(exe.to_path_buf()),
        )
    }

    /// The time of a child is for its test. One that would start a compiler in
    /// it says at once what has to be built before.
    #[cfg(unix)]
    #[test]
    fn a_test_in_a_child_starts_no_compiler() {
        let test = "binaries::tests::a_test_in_a_child_starts_no_compiler";
        let app = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/documents");
        if !run_isolated(test) {
            return;
        }
        let out = tempfile::tempdir().unwrap();
        let build = || crate::runtime::tests::build_guest_component(&app, out.path());
        let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(build)).unwrap_err();
        let refused = refused.downcast_ref::<String>().unwrap();
        assert!(refused.contains("capsules/documents"), "{refused}");
        assert!(
            refused.contains("name it in run_isolated_with"),
            "{refused}"
        );
        assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn source_home_running_runtime_keeps_the_named_dev_opt_in() {
        if !run_isolated("binaries::tests::source_home_running_runtime_keeps_the_named_dev_opt_in")
        {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let exe = temp.path().join("dev-runtime");
        std::fs::write(&exe, b"source runtime").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let refused = admit_fixture_runtime(temp.path(), &exe).unwrap_err();
        let message = format!("{refused:#}");
        assert!(
            message.contains("No trusted source configured"),
            "{message}"
        );
        assert!(message.contains("dev_mode = true"), "{message}");
        std::fs::write(temp.path().join("config.toml"), "dev_mode = true\n").unwrap();
        let _readonly = ReadonlyTemp::enter();
        let admitted = admit_fixture_runtime(temp.path(), &exe).expect("dev admit must not copy");
        drop(_readonly);
        assert!(admitted.signed_checksum().is_err());
        let held = admitted.prepare().unwrap();
        assert_eq!(held.held_content_sha256().len(), 64);
        assert!(held.exec_path().exists());
    }

    #[cfg(unix)]
    #[test]
    fn signed_running_runtime_holds_the_release_bytes() {
        if !run_isolated("binaries::tests::signed_running_runtime_holds_the_release_bytes") {
            return;
        }
        let fixture = crate::installed_release::tests::Fixture::new();
        let binary = fixture.data.join("runtime");
        let digest = hex::encode(sha2::Sha256::digest(b"installed signed runtime"));
        let _readonly = ReadonlyTemp::enter();
        let admitted = admit_fixture_runtime(&fixture.data, &binary).expect("admit must not copy");
        drop(_readonly);
        assert_eq!(
            admitted.signed_checksum().unwrap(),
            format!("sha256:{digest}")
        );
        let held = admitted.prepare().unwrap();
        assert_eq!(held.signed_checksum().unwrap(), format!("sha256:{digest}"));
        assert!(held.exec_path().exists());
    }

    #[cfg(unix)]
    #[test]
    fn same_bytes_at_another_path_are_admitted_without_a_copy() {
        if !run_isolated("binaries::tests::same_bytes_at_another_path_are_admitted_without_a_copy")
        {
            return;
        }
        let fixture = crate::installed_release::tests::Fixture::new();
        let binary = fixture.data.join("runtime");
        let same = fixture.data.join("runtime-copy");
        std::fs::copy(&binary, &same).unwrap();
        std::fs::set_permissions(&same, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _env = RuntimePathEnv::point_at(&binary);
        let _readonly = ReadonlyTemp::enter();
        let admitted = admit_fixture_runtime(&fixture.data, &same).unwrap();
        drop(_readonly);
        drop(_env);
        std::fs::write(&same, b"tampered caller path").unwrap();
        let held = admitted.prepare().unwrap();
        let digest = hex::encode(sha2::Sha256::digest(b"installed signed runtime"));
        assert_eq!(held.signed_checksum().unwrap(), format!("sha256:{digest}"));
        assert_eq!(held.held_content_sha256(), digest);
    }

    #[cfg(unix)]
    #[test]
    fn different_bytes_are_refused_even_when_environment_names_the_release() {
        if !run_isolated(
            "binaries::tests::different_bytes_are_refused_even_when_environment_names_the_release",
        ) {
            return;
        }
        let fixture = crate::installed_release::tests::Fixture::new();
        let binary = fixture.data.join("runtime");
        let other = fixture.data.join("other-runtime");
        std::fs::write(&other, b"not the signed runtime").unwrap();
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _env = RuntimePathEnv::point_at(&binary);
        let error = admit_fixture_runtime(&fixture.data, &other).unwrap_err();
        drop(_env);
        assert!(
            error
                .to_string()
                .contains("running binary is not the installed release"),
            "{error:#}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn dev_hold_fingerprint_is_the_held_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime");
        std::fs::write(&path, b"held-bytes").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let held = setup::verified_executable::VerifiedExecutable::unchecked(&path).unwrap();
        std::fs::write(&path, b"replaced-path").unwrap();
        let digest = held.held_content_sha256();
        assert_eq!(digest, hex::encode(sha2::Sha256::digest(b"held-bytes")));
    }

    /// The kept hash speeds up the launch check only. Here it is as wrong as it
    /// can be: it says "good" for bytes that are not. The start check refuses
    /// them by reading them, with that kept result still in memory.
    #[cfg(unix)]
    #[test]
    fn a_kept_good_hash_never_lets_changed_bytes_start() {
        use crate::program_digest::tests::{
            full_reads, let_the_clock_move, needs_fine_times, plant, rely_on_this_machine,
        };
        let _relied = rely_on_this_machine();
        let folder = tempfile::tempdir().unwrap();
        let install = folder.path().join("runtime");
        std::fs::write(&install, b"signed program").unwrap();
        std::fs::set_permissions(&install, std::fs::Permissions::from_mode(0o755)).unwrap();
        needs_fine_times(&install);
        let install = std::fs::canonicalize(install).unwrap();
        let fixture = crate::installed_release::tests::Fixture::bound_to(&install);
        let good = hex::encode(sha2::Sha256::digest(b"signed program"));
        let admit = || admit_runtime(&fixture.data, || Ok(good.clone()), || Ok(install.clone()));

        // An unchanged program is read once, checked every time, and starts.
        admit().unwrap();
        let reads = full_reads();
        let admitted = admit().unwrap();
        assert_eq!(full_reads(), reads, "the kept hash answered");
        admitted.prepare().unwrap();

        // Changed bytes: the launch check reads them and refuses.
        let_the_clock_move();
        std::fs::write(&install, b"forged program").unwrap();
        assert!(admit().is_err());

        // The worst case: "good" is kept for exactly these changed bytes.
        plant(&install, &good);
        let reads = full_reads();
        let admitted = admit().expect("the kept result says the installation matches");
        let Err(refused) = admitted.prepare() else {
            panic!("changed bytes were started");
        };
        assert!(
            format!("{refused:#}").contains("differs from signed release digest"),
            "{refused:#}"
        );
        admit().expect("the kept result was not dropped");
        assert_eq!(full_reads(), reads, "the start check refused on its own");

        // Setup, update and repair do not ask the kept result.
        let source = setup::installed_release_source(&fixture.data)
            .unwrap()
            .unwrap();
        let full = crate::installed_release::read_signed_release(
            &fixture.data,
            &install,
            &source,
            false,
            false,
        );
        assert!(full.is_err(), "a full check used the kept hash");
    }

    /// Parent admits the test binary, `prepare` makes the macOS private copy,
    /// and the child started from that copy admits its own bytes.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_child_of_private_copy_readmits() {
        use elastos_common::test_process::TestCommand as _;
        if std::env::var_os("ELASTOS_S5A_READMIT").is_some() {
            let data = std::env::var("ELASTOS_S5A_DATA").unwrap();
            let install = std::env::var("ELASTOS_S5A_INSTALL").unwrap();
            let exe = std::env::current_exe().unwrap();
            if exe.as_path() == std::path::Path::new(&install) {
                eprintln!("child current_exe is still the install path");
                std::process::exit(3);
            }
            match checked_running_runtime(std::path::Path::new(&data)) {
                Ok(admitted) => {
                    if admitted.signed_checksum().is_err() {
                        eprintln!("child admission has no signed digest");
                        std::process::exit(4);
                    }
                    std::fs::write(std::env::var("ELASTOS_S5A_MARKER").unwrap(), b"admitted")
                        .unwrap();
                    std::process::exit(0);
                }
                Err(error) => {
                    eprintln!("child readmit refused: {error:#}");
                    std::process::exit(2);
                }
            }
        }
        let exe = std::env::current_exe().unwrap();
        let install = InstallableRuntime::of(&exe);
        let fixture = crate::installed_release::tests::Fixture::bound_to(&install.path);
        let marker = fixture.data.join("child-admitted");
        let admitted = checked_running_runtime(&fixture.data).unwrap();
        let prepared = admitted.prepare().unwrap();
        let output = std::process::Command::new(prepared.exec_path())
            .arg("--exact")
            .arg("binaries::tests::macos_child_of_private_copy_readmits")
            .env("ELASTOS_S5A_READMIT", "1")
            .env("ELASTOS_S5A_DATA", &fixture.data)
            .env("ELASTOS_S5A_INSTALL", &install.path)
            .env("ELASTOS_S5A_MARKER", &marker)
            .test_output()
            .unwrap();
        assert!(
            output.status.success(),
            "status {:?} stdout {} stderr {}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(std::fs::read(&marker).unwrap(), b"admitted");
    }

    /// The parent drops `prepared` while this child is still running. The child
    /// holds the private copy the way `run_serve` does, and the production
    /// supersession watch follows the signed install.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_detached_copy_outlives_prepared_and_yields_when_the_install_changes() {
        const TEST_NAME: &str = "binaries::tests::macos_detached_copy_outlives_prepared_and_yields_when_the_install_changes";
        if std::env::var_os("ELASTOS_S5A_GRANDCHILD").is_some() {
            let data = std::env::var("ELASTOS_S5A_DATA").unwrap();
            match checked_running_runtime(std::path::Path::new(&data)) {
                Ok(admitted) => {
                    if admitted.signed_checksum().is_err() {
                        eprintln!("grandchild admission has no signed digest");
                        std::process::exit(4);
                    }
                    std::process::exit(0);
                }
                Err(error) => {
                    eprintln!("grandchild readmit refused: {error:#}");
                    std::process::exit(2);
                }
            }
        }
        if std::env::var_os("ELASTOS_S5A_DETACHED").is_some() {
            macos_detached_serve();
            return;
        }
        let exe = std::env::current_exe().unwrap();
        // `InstallableRuntime::of` can return the running test binary. This test
        // replaces the install, so the signed file is always a separate copy.
        let install_hold = tempfile::tempdir().unwrap();
        let install_path = install_hold.path().join("runtime");
        std::fs::copy(&exe, &install_path).unwrap();
        std::fs::set_permissions(&install_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_ne!(
            std::fs::canonicalize(&install_path).unwrap(),
            std::fs::canonicalize(&exe).unwrap(),
            "the signed install must not be the running test binary"
        );
        let fixture = crate::installed_release::tests::Fixture::bound_to(&install_path);
        let ready = fixture.data.join("detached-ready");
        let go = fixture.data.join("detached-go");
        let grand = fixture.data.join("grandchild-admitted");
        let admitted = checked_running_runtime(&fixture.data).unwrap();
        let mut prepared = admitted.prepare().unwrap();
        let exec_path = prepared.exec_path().to_path_buf();
        assert!(
            exec_path
                .parent()
                .and_then(|dir| dir.file_name())
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("elastos-exec-")),
            "private copy path {}",
            exec_path.display()
        );
        // A failed wait ends it and removes the copy, so macOS checks it first.
        elastos_common::first_check::let_macos_check([exec_path.clone()]);
        let mut command = std::process::Command::new(&exec_path);
        command
            .arg("--exact")
            .arg(TEST_NAME)
            .env("ELASTOS_S5A_DETACHED", "1")
            .env("ELASTOS_S5A_DATA", &fixture.data)
            .env("ELASTOS_S5A_READY", &ready)
            .env("ELASTOS_S5A_GO", &go)
            .env("ELASTOS_S5A_MARKER", &grand)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::inherit())
            .stderr(std::process::Stdio::inherit());
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.spawn().unwrap();
        let _kill = KillProcessGroup(child.id() as i32);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
        while !ready.exists() {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("detached child exited before ready: {status}");
            }
            assert!(
                std::time::Instant::now() < deadline,
                "detached child did not become ready"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        prepared.persist_private_copy();
        drop(prepared);
        std::thread::sleep(std::time::Duration::from_secs(5));
        assert!(
            child.try_wait().unwrap().is_none(),
            "detached child died after the parent dropped its private copy"
        );
        assert!(
            exec_path.exists(),
            "private copy was removed while the child was running"
        );
        std::fs::write(&go, b"go").unwrap();
        let grand_deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
        while !grand.exists() {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("detached child exited before its child re-admitted: {status}");
            }
            assert!(
                std::time::Instant::now() < grand_deadline,
                "child of the detached runtime did not re-admit"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(std::fs::read(&grand).unwrap(), b"ok");
        let replacement = install_path.with_extension("next");
        std::fs::write(&replacement, b"a different installed runtime").unwrap();
        std::fs::set_permissions(&replacement, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&replacement, &install_path).unwrap();
        let exit_deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            assert!(
                std::time::Instant::now() < exit_deadline,
                "detached child did not exit 75 after the installed binary changed"
            );
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        assert_eq!(status.code(), Some(75), "{status}");
        assert!(
            !exec_path.exists(),
            "private copy remained after the stale host exited"
        );
    }

    #[cfg(target_os = "macos")]
    fn macos_detached_serve() {
        use elastos_common::test_process::TestCommand as _;
        let data = std::path::PathBuf::from(std::env::var("ELASTOS_S5A_DATA").unwrap());
        let ready = std::path::PathBuf::from(std::env::var("ELASTOS_S5A_READY").unwrap());
        let go = std::path::PathBuf::from(std::env::var("ELASTOS_S5A_GO").unwrap());
        let grand = std::path::PathBuf::from(std::env::var("ELASTOS_S5A_MARKER").unwrap());
        let held = crate::host_lock::hold_running_exec_copy().unwrap_or_else(|error| {
            eprintln!("adopt failed: {error:#}");
            std::process::exit(2);
        });
        if held.is_none() {
            eprintln!("detached process was not started from a private exec copy");
            std::process::exit(3);
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            crate::host_lock::spawn_installed_binary_supersession_watch(&data, "serve");
            std::fs::write(&ready, b"ready").unwrap();
            while !go.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg("binaries::tests::macos_detached_copy_outlives_prepared_and_yields_when_the_install_changes")
                .env("ELASTOS_S5A_GRANDCHILD", "1")
                .env("ELASTOS_S5A_DATA", &data)
                .env_remove("ELASTOS_S5A_DETACHED")
                .test_status()
                .unwrap();
            std::fs::write(
                &grand,
                if status.success() {
                    &b"ok"[..]
                } else {
                    &b"bad"[..]
                },
            )
            .unwrap();
            std::future::pending::<()>().await
        });
    }

    #[cfg(target_os = "macos")]
    struct KillProcessGroup(i32);

    #[cfg(target_os = "macos")]
    impl Drop for KillProcessGroup {
        fn drop(&mut self) {
            unsafe {
                libc::kill(-self.0, libc::SIGKILL);
                libc::waitpid(self.0, std::ptr::null_mut(), 0);
            }
        }
    }

    /// Upstream `node` carries passive content metadata (`role` content, `type`
    /// data, destination `capsules/node`) on the same component whose executable
    /// is installed under `libexec/`. Browser setup does not install that content
    /// folder. Start still binds the signed host row. A non-content role keeps
    /// the folder refusal, and a replaced executable keeps the digest refusal.
    #[cfg(unix)]
    #[test]
    fn installed_node_with_passive_content_metadata_uses_its_host_row() {
        use std::fs;
        let (fixture, binary, alias) = node_with_content_metadata(true);
        assert!(
            !fixture.data.join("capsules/node").exists(),
            "the content folder is not installed"
        );
        assert_eq!(
            crate::setup::admit_installed_native_component(&fixture.data, "node", &alias, None)
                .unwrap(),
            None
        );
        crate::setup::verify_installed_component_start(&fixture.data, "node", &alias).unwrap();
        fs::write(&binary, b"replaced node executable").unwrap();
        let error = crate::setup::verify_installed_component_start(&fixture.data, "node", &alias)
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("signed release digest"),
            "{error:#}"
        );

        let (fixture, _binary, alias) = node_with_content_metadata(false);
        let error =
            crate::setup::admit_installed_native_component(&fixture.data, "node", &alias, None)
                .unwrap_err();
        let text = format!("{error:#}");
        assert!(
            text.contains("capsule.json") || text.contains("bundle"),
            "{text}"
        );
    }

    #[cfg(unix)]
    fn node_with_content_metadata(
        passive: bool,
    ) -> (
        crate::installed_release::tests::Fixture,
        std::path::PathBuf,
        std::path::PathBuf,
    ) {
        use crate::installed_release::tests::{raw_cid, Fixture};
        use serde_json::json;
        use sha2::Sha256;
        use std::fs;
        use std::os::unix::fs::{symlink, PermissionsExt};
        let mut fixture = Fixture::new();
        let binary = fixture.data.join("libexec/browser/node/fixture/bin/node");
        let alias = fixture.data.join("bin/node");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::create_dir_all(alias.parent().unwrap()).unwrap();
        fs::write(&binary, b"signed node executable").unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&binary, &alias).unwrap();
        let platform = crate::setup::detect_platform();
        let role = if passive { "content" } else { "app" };
        let executable = format!("sha256:{:x}", Sha256::digest(b"signed node executable"));
        let mut components = json!({
            "schema":"elastos.components/v1", "capsules":{}, "profiles":{},
            "external":{"node":{"platforms":{(platform.clone()):{
                "install_path":"libexec/browser/node/fixture", "binary_path":"bin/node",
                "extract_path":"node-fixture", "checksum":format!("sha256:{}", "a".repeat(64)),
                "release_path":"node-fixture.tar.gz", "cid":raw_cid(b"node archive"), "size":12,
                "executable_checksum": executable
            }}}}
        });
        components["external"]["node"]["capsule_metadata"] = json!({
            "role": role,
            "type": "data",
            "install_path": "capsules/node",
            "platforms": {(platform):{
                "install_path":"capsules/node", "extract_path":"node-fixture",
                "checksum":format!("sha256:{}", "b".repeat(64)),
                "release_path":"node-content.tar.gz", "cid":raw_cid(b"node content"), "size":12
            }}
        });
        fs::write(
            fixture.data.join("components.json"),
            serde_json::to_vec(&components).unwrap(),
        )
        .unwrap();
        fixture.bind_native_records();
        (fixture, binary, alias)
    }
}
