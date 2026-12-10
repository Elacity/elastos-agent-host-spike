//! Plain bridge policies. Each plan grants only the resources its role needs.

use crate::{check_test_confinement_available, CONFINEMENT_REFUSAL};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Network {
    #[default]
    None,
    /// TCP and UDP egress, plus the host resolver. No listening socket.
    Exit,
    /// TCP to loopback only. No DNS, no bind, and no other hosts.
    Loopback,
    /// TCP bind, accept, and loopback traffic. No DNS, no UDP, and no other hosts.
    LoopbackBind,
    /// Loopback and swarm TCP/UDP, including QUIC. No Unix sockets.
    Ipfs,
}

/// Paths a role may use. Directory creation happens only after the host
/// confinement check has succeeded.
#[derive(Debug, Default)]
pub(super) struct Role {
    pub network: Network,
    pub children: bool,
    pub sockets: Vec<PathBuf>,
    pub socket_dirs: Vec<PathBuf>,
    pub executables: Vec<PathBuf>,
    pub executable_trees: Vec<PathBuf>,
    pub writable_dirs: Vec<PathBuf>,
    /// Directories that already exist. The plan grants write and does not
    /// create them or change their mode.
    pub existing_writes: Vec<PathBuf>,
    pub read_dirs: Vec<PathBuf>,
    /// Directories that already exist. The plan grants read and refuses to
    /// start when one is missing.
    pub required_read_dirs: Vec<PathBuf>,
    pub files: Vec<PathBuf>,
    /// Regular files the role may read and may not create or replace.
    pub read_files: Vec<PathBuf>,
    pub denies: Vec<PathBuf>,
    pub deny_trees: Vec<PathBuf>,
    /// Directories created for the role and not granted as writable trees.
    pub private_dirs: Vec<PathBuf>,
    /// Values set after the profile clears the process environment.
    pub preserved_env: Vec<(&'static str, PathBuf)>,
}

#[derive(Debug)]
pub struct ExitPlan {
    sockets: Vec<PathBuf>,
}

#[derive(Debug)]
pub struct IpfsPlan {
    home: PathBuf,
    kubo: Option<PathBuf>,
}

#[derive(Debug)]
pub struct BrowserEnginePlan {
    helpers: Vec<PathBuf>,
    sockets: Vec<PathBuf>,
    roots: Vec<PathBuf>,
}

#[derive(Debug)]
pub struct ContentBlockGraphPlan {
    home: PathBuf,
    coord: PathBuf,
    coord_tmp: PathBuf,
}

#[derive(Debug)]
pub struct MediaPlan {
    staging: PathBuf,
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
}

#[derive(Debug)]
pub struct CustodyPlan {
    home: PathBuf,
    roots: Vec<PathBuf>,
}

#[derive(Debug)]
pub struct TunnelPlan {
    cloudflared: Option<PathBuf>,
}

#[derive(Debug)]
pub struct SitePlan {
    root: PathBuf,
}

#[derive(Debug)]
pub enum FencePlan {
    StdioOnly,
    /// The canonical Home path also sent to the provider in Init.
    WebSpace(PathBuf),
    Exit(ExitPlan),
    Ipfs(IpfsPlan),
    BrowserEngine(BrowserEnginePlan),
    ContentBlockGraph(ContentBlockGraphPlan),
    Media(MediaPlan),
    /// Outbound HTTP, HTTPS and DNS. No Home path is granted.
    Availability,
    /// Owner-only custody roots. The Home itself is not a grant.
    Custody(CustodyPlan),
    /// Protocol pipes only. Source bytes and staging stay in the runtime.
    Protect,
    /// One cloudflared binary plus outbound TCP, UDP and DNS.
    Tunnel(TunnelPlan),
    /// Read-only site root and loopback TCP.
    Site(SitePlan),
}

impl FencePlan {
    /// Unix socket paths named by the Exit configuration. An empty list still
    /// grants TCP, UDP and DNS egress, which is the Exit contract.
    pub fn exit(sockets: Vec<PathBuf>) -> Result<Self, &'static str> {
        let mut accepted = Vec::with_capacity(sockets.len());
        for socket in sockets {
            accepted.push(accept_socket(&socket)?);
        }
        Ok(Self::Exit(ExitPlan { sockets: accepted }))
    }

    /// The canonical Home. The plan grants the IPFS repositories under it,
    /// the coord files beside them, kubo when it is installed there, and
    /// loopback plus swarm.
    pub fn ipfs(home: PathBuf) -> Result<Self, &'static str> {
        if home
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return Err(CONFINEMENT_REFUSAL);
        }
        let home = if home.exists() {
            home.canonicalize().map_err(|_| CONFINEMENT_REFUSAL)?
        } else {
            home
        };
        accept_directory(&home)?;
        let kubo = installed_kubo(&home)?;
        Ok(Self::Ipfs(IpfsPlan { home, kubo }))
    }

    /// Helper programs, IPC and VM sockets, and the session or VM roots named
    /// by the adapter configuration.
    pub fn browser_engine(
        helpers: Vec<PathBuf>,
        sockets: Vec<PathBuf>,
        roots: Vec<PathBuf>,
    ) -> Result<Self, &'static str> {
        let mut accepted_helpers = Vec::with_capacity(helpers.len());
        for helper in helpers {
            accepted_helpers.push(accept_helper(&helper)?);
        }
        let mut accepted_sockets = Vec::with_capacity(sockets.len());
        for socket in sockets {
            accepted_sockets.push(accept_socket(&socket)?);
        }
        let mut accepted_roots = Vec::with_capacity(roots.len());
        for root in roots {
            accept_writable_root(&root)?;
            accepted_roots.push(root);
        }
        Ok(Self::BrowserEngine(BrowserEnginePlan {
            helpers: accepted_helpers,
            sockets: accepted_sockets,
            roots: accepted_roots,
        }))
    }

    /// The canonical Home. The plan reads the Kubo coord file and its
    /// replacement inode, and it may open TCP only to loopback.
    pub fn content_block_graph(home: PathBuf) -> Result<Self, &'static str> {
        if home
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
            || !home.exists()
        {
            return Err(CONFINEMENT_REFUSAL);
        }
        let home = home.canonicalize().map_err(|_| CONFINEMENT_REFUSAL)?;
        accept_directory(&home)?;
        let coord = home.join("ipfs-coords.json");
        let coord_tmp = home.join("ipfs-coords.tmp");
        for path in [&coord, &coord_tmp] {
            if path
                .symlink_metadata()
                .is_ok_and(|meta| meta.file_type().is_symlink())
            {
                return Err(CONFINEMENT_REFUSAL);
            }
            if path.exists() && !is_real_file(path)? {
                return Err(CONFINEMENT_REFUSAL);
            }
        }
        Ok(Self::ContentBlockGraph(ContentBlockGraphPlan {
            home,
            coord,
            coord_tmp,
        }))
    }

    /// The staging directory plus the two named media tools. The tools stay
    /// outside the staging tree, and the plan grants no network.
    pub fn media(
        staging: PathBuf,
        ffmpeg: PathBuf,
        ffprobe: PathBuf,
    ) -> Result<Self, &'static str> {
        accept_writable_root(&staging)?;
        if !is_real_dir(&staging)? {
            return Err(CONFINEMENT_REFUSAL);
        }
        let staging = staging.canonicalize().map_err(|_| CONFINEMENT_REFUSAL)?;
        let ffmpeg = existing_helper(&ffmpeg)?;
        let ffprobe = existing_helper(&ffprobe)?;
        if ffmpeg.starts_with(&staging) || ffprobe.starts_with(&staging) {
            return Err(CONFINEMENT_REFUSAL);
        }
        Ok(Self::Media(MediaPlan {
            staging,
            ffmpeg,
            ffprobe,
        }))
    }

    /// Outbound HTTP and HTTPS, including the host resolver. No path is named,
    /// so the Home and its device key stay outside the grant.
    pub fn availability() -> Self {
        Self::Availability
    }

    /// The Home and the roots named by custody init. `names` is `None` for the
    /// legacy root, where `base` is that root. Otherwise each name is `inactive`
    /// or `pools/` plus 64 lowercase hex digits, joined under `base`.
    /// A missing root or a root that is not mode `0700` is not granted. A
    /// symlink root refuses the start. The Home is only the deny anchor.
    pub fn custody(
        home: PathBuf,
        base: PathBuf,
        names: Option<Vec<String>>,
    ) -> Result<Self, &'static str> {
        let home = canonical_directory(&home)?;
        reject_symlink(&base)?;
        plain_absolute(&base)?;
        let mut pending = Vec::new();
        match names {
            None => pending.push(base),
            Some(names) => {
                if names.is_empty() || names.len() > 8 {
                    return Err(CONFINEMENT_REFUSAL);
                }
                let mut seen = Vec::new();
                for name in names {
                    if !custody_root_name(&name) || seen.iter().any(|seen| seen == &name) {
                        return Err(CONFINEMENT_REFUSAL);
                    }
                    seen.push(name.clone());
                    pending.push(base.join(name));
                }
            }
        }
        let mut roots = Vec::new();
        for path in pending {
            reject_symlink(&path)?;
            let Some(root) = owner_only_directory(&path)? else {
                continue;
            };
            if root == home || !root.starts_with(&home) {
                return Err(CONFINEMENT_REFUSAL);
            }
            accept_writable_root(&root)?;
            roots.push(root);
        }
        Ok(Self::Custody(CustodyPlan { home, roots }))
    }

    /// The protect process has no path and no network. Its init refuses a
    /// base path, and the runtime keeps the source and the staging files.
    pub fn protect() -> Self {
        Self::Protect
    }

    /// The cloudflared binary this provider will exec. A configured path that
    /// is not a file refuses the start. With no configured path, the plan uses
    /// the same lookup order as tunnel-provider and grants nothing when that
    /// lookup finds no file, so the provider can still answer init.
    pub fn tunnel(provider: &Path, configured: Option<&Path>) -> Result<Self, &'static str> {
        let cloudflared = resolve_cloudflared(provider, configured)?;
        Ok(Self::Tunnel(TunnelPlan { cloudflared }))
    }

    /// The canonical site root. It is read-only, and it is not the Home.
    pub fn site(root: PathBuf) -> Result<Self, &'static str> {
        let root = canonical_directory(&root)?;
        accept_writable_root(&root)?;
        Ok(Self::Site(SitePlan { root }))
    }

    /// The canonical site root, so Init names the directory the profile grants.
    pub fn site_root(&self) -> Option<&Path> {
        match self {
            Self::Site(plan) => Some(&plan.root),
            _ => None,
        }
    }

    /// Build a fresh command around the checked executable. The caller adds
    /// only stdio and process-group ownership after this step.
    pub fn command(self, executable: &Path) -> Result<Command, &'static str> {
        check_test_confinement_available()?;
        if !executable.is_absolute() {
            return Err(CONFINEMENT_REFUSAL);
        }
        let home = match &self {
            Self::WebSpace(home) => Some(home.as_path()),
            _ => None,
        };
        let role = self.role()?;
        self::platform::build(executable, home, &role)
    }

    fn role(&self) -> Result<Role, &'static str> {
        let mut role = Role::default();
        match self {
            Self::StdioOnly | Self::WebSpace(_) => {}
            Self::Exit(plan) => {
                role.network = Network::Exit;
                role.sockets = plan.sockets.clone();
                role.socket_dirs = parent_dirs(&plan.sockets)?;
            }
            Self::Ipfs(plan) => {
                role.network = Network::Ipfs;
                role.children = plan.kubo.is_some();
                if let Some(kubo) = &plan.kubo {
                    role.executables.push(kubo.clone());
                }
                role.writable_dirs = vec![
                    plan.home.join("ipfs-repo"),
                    plan.home.join("ipfs-public-repo"),
                ];
                role.files = ipfs_state_files(&plan.home);
                if !plan.home.exists() {
                    role.private_dirs.push(plan.home.clone());
                }
                role.denies
                    .push(plan.home.join("identity").join("device.key"));
                role.deny_trees
                    .push(plan.home.join("ElastOS/SystemServices/Wallet"));
                // A Home under the temp directory cannot also receive a temp
                // read grant: that grant would cover the Home's secrets, and
                // Linux cannot exclude a child of an allowed directory.
                if let Some(temp) = import_temp(&plan.home) {
                    role.read_dirs.push(temp);
                }
                if cfg!(target_os = "macos") {
                    role.read_dirs.push(plan.home.clone());
                }
            }
            Self::BrowserEngine(plan) => {
                role.children = !plan.helpers.is_empty();
                let (trees, literals) = helper_grants(&plan.helpers)?;
                role.executable_trees = trees;
                role.executables = literals;
                role.sockets = plan.sockets.clone();
                role.socket_dirs = parent_dirs(&plan.sockets)?;
                role.writable_dirs = plan.roots.clone();
            }
            Self::ContentBlockGraph(plan) => {
                role.network = Network::Loopback;
                role.read_files = vec![plan.coord.clone(), plan.coord_tmp.clone()];
                role.denies
                    .push(plan.home.join("identity").join("device.key"));
                role.deny_trees
                    .push(plan.home.join("ElastOS/SystemServices/Wallet"));
            }
            Self::Media(plan) => {
                role.children = true;
                role.executables = vec![plan.ffmpeg.clone(), plan.ffprobe.clone()];
                role.writable_dirs = vec![plan.staging.clone()];
            }
            Self::Availability => {
                role.network = Network::Exit;
            }
            Self::Custody(plan) => {
                role.existing_writes = plan.roots.clone();
                role.denies
                    .push(plan.home.join("identity").join("device.key"));
                role.deny_trees
                    .push(plan.home.join("ElastOS/SystemServices/Wallet"));
            }
            Self::Protect => {}
            Self::Tunnel(plan) => {
                if let Some(cloudflared) = &plan.cloudflared {
                    role.children = true;
                    role.network = Network::Exit;
                    role.executables.push(cloudflared.clone());
                    role.preserved_env
                        .push(("ELASTOS_CLOUDFLARED_BIN", cloudflared.clone()));
                }
            }
            Self::Site(plan) => {
                role.network = Network::LoopbackBind;
                role.required_read_dirs.push(plan.root.clone());
            }
        }
        Ok(role)
    }
}

fn nonempty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn safe_text(path: &Path) -> Result<&str, &'static str> {
    path.to_str()
        .filter(|text| {
            !text.is_empty()
                && !text
                    .bytes()
                    .any(|byte| matches!(byte, b'"' | b'\\' | b'\n' | b'\r' | b'\0'))
        })
        .ok_or(CONFINEMENT_REFUSAL)
}

fn plain_absolute(path: &Path) -> Result<(), &'static str> {
    if !path.is_absolute() {
        return Err(CONFINEMENT_REFUSAL);
    }
    safe_text(path)?;
    if path.components().any(|component| {
        matches!(
            component,
            std::path::Component::ParentDir | std::path::Component::CurDir
        )
    }) {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(())
}

fn accept_socket(path: &Path) -> Result<PathBuf, &'static str> {
    plain_absolute(path)?;
    if path
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return Err(CONFINEMENT_REFUSAL);
    }
    let parent = path.parent().ok_or(CONFINEMENT_REFUSAL)?;
    if parent.as_os_str().is_empty() || path.file_name().is_none() {
        return Err(CONFINEMENT_REFUSAL);
    }
    if parent.exists() && !dir_or_dir_link(parent)? {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(path.to_path_buf())
}

fn accept_helper(path: &Path) -> Result<PathBuf, &'static str> {
    plain_absolute(path)?;
    if path.exists() && !is_real_file(path)? {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(path.to_path_buf())
}

fn existing_helper(path: &Path) -> Result<PathBuf, &'static str> {
    let path = accept_helper(path)?;
    if !is_real_file(&path)? {
        return Err(CONFINEMENT_REFUSAL);
    }
    path.canonicalize().map_err(|_| CONFINEMENT_REFUSAL)
}

fn accept_directory(path: &Path) -> Result<(), &'static str> {
    plain_absolute(path)?;
    if path.exists() && !is_real_dir(path)? {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(())
}

fn accept_writable_root(path: &Path) -> Result<(), &'static str> {
    accept_directory(path)?;
    if matches!(
        path.to_str(),
        Some("/" | "/tmp" | "/private/tmp" | "/var/tmp" | "/private/var/tmp")
    ) {
        return Err(CONFINEMENT_REFUSAL);
    }
    if path.join("identity").join("device.key").exists()
        || path.join("ElastOS/SystemServices/Wallet").exists()
    {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(())
}

fn reject_symlink(path: &Path) -> Result<(), &'static str> {
    if path
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(())
}

fn canonical_directory(path: &Path) -> Result<PathBuf, &'static str> {
    reject_symlink(path)?;
    if !path.exists() {
        return Err(CONFINEMENT_REFUSAL);
    }
    let path = path.canonicalize().map_err(|_| CONFINEMENT_REFUSAL)?;
    accept_directory(&path)?;
    if !is_real_dir(&path)? {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(path)
}

/// `Ok(None)` when the directory is absent or is not mode `0700` owned by
/// this user. A symlink or a non-directory refuses the start.
fn owner_only_directory(path: &Path) -> Result<Option<PathBuf>, &'static str> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(CONFINEMENT_REFUSAL),
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(CONFINEMENT_REFUSAL);
    }
    use std::os::unix::fs::MetadataExt;
    if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o777 != 0o700 {
        return Ok(None);
    }
    path.canonicalize()
        .map_err(|_| CONFINEMENT_REFUSAL)
        .map(Some)
}

fn custody_root_name(name: &str) -> bool {
    name == "inactive"
        || name.strip_prefix("pools/").is_some_and(|hex| {
            hex.len() == 64
                && hex
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
}

fn resolved_executable(path: &Path) -> Result<PathBuf, &'static str> {
    plain_absolute(path)?;
    let metadata = std::fs::symlink_metadata(path).map_err(|_| CONFINEMENT_REFUSAL)?;
    let file = if metadata.file_type().is_symlink() || metadata.is_file() {
        let file = path.canonicalize().map_err(|_| CONFINEMENT_REFUSAL)?;
        if !file.is_file() {
            return Err(CONFINEMENT_REFUSAL);
        }
        file
    } else {
        return Err(CONFINEMENT_REFUSAL);
    };
    plain_absolute(&file)?;
    Ok(file)
}

fn resolve_cloudflared(
    provider: &Path,
    configured: Option<&Path>,
) -> Result<Option<PathBuf>, &'static str> {
    resolve_cloudflared_from(provider, configured, nonempty_env, std::env::var_os("PATH"))
}

fn resolve_cloudflared_from(
    provider: &Path,
    configured: Option<&Path>,
    env: impl Fn(&str) -> Option<String>,
    path_var: Option<std::ffi::OsString>,
) -> Result<Option<PathBuf>, &'static str> {
    if let Some(path) = configured {
        return Ok(Some(resolved_executable(path)?));
    }
    let mut candidates = Vec::new();
    if let Some(path) = env("ELASTOS_CLOUDFLARED_BIN") {
        candidates.push(PathBuf::from(path));
    }
    if let Some(dir) = provider.parent() {
        candidates.push(dir.join("cloudflared"));
        if let Some(capsule_root) = dir.parent().and_then(|parent| parent.parent()) {
            candidates.push(
                capsule_root
                    .join("bin")
                    .join(cloudflared_platform_dir())
                    .join("cloudflared"),
            );
        }
    }
    if let Some(home) = env("HOME") {
        candidates.push(PathBuf::from(home).join(".local/share/elastos/bin/cloudflared"));
    }
    if let Some(data) = env("ELASTOS_DATA_DIR") {
        candidates.push(PathBuf::from(data).join("bin/cloudflared"));
    }
    if let Some(path_var) = path_var {
        for dir in std::env::split_paths(&path_var) {
            candidates.push(dir.join("cloudflared"));
        }
    }
    for candidate in candidates {
        if let Ok(path) = resolved_executable(&candidate) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn cloudflared_platform_dir() -> &'static str {
    match (std::env::consts::ARCH, std::env::consts::OS) {
        ("x86_64", "linux") => "x86_64-linux",
        ("aarch64", "linux") => "aarch64-linux",
        ("x86_64", "macos") => "x86_64-darwin",
        ("aarch64", "macos") => "aarch64-darwin",
        _ => "unknown",
    }
}

fn dir_or_dir_link(path: &Path) -> Result<bool, &'static str> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| CONFINEMENT_REFUSAL)?;
    if meta.is_dir() {
        return Ok(true);
    }
    if meta.file_type().is_symlink() {
        let target = path.canonicalize().map_err(|_| CONFINEMENT_REFUSAL)?;
        return Ok(target.is_dir());
    }
    Ok(false)
}

fn is_real_dir(path: &Path) -> Result<bool, &'static str> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| CONFINEMENT_REFUSAL)?;
    Ok(metadata.is_dir())
}

fn is_real_file(path: &Path) -> Result<bool, &'static str> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| CONFINEMENT_REFUSAL)?;
    Ok(metadata.is_file())
}

fn parent_dirs(paths: &[PathBuf]) -> Result<Vec<PathBuf>, &'static str> {
    let mut dirs = Vec::new();
    for path in paths {
        let parent = path.parent().ok_or(CONFINEMENT_REFUSAL)?;
        let dir = if parent.exists() {
            parent.canonicalize().map_err(|_| CONFINEMENT_REFUSAL)?
        } else {
            parent.to_path_buf()
        };
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    Ok(dirs)
}

fn installed_kubo(home: &Path) -> Result<Option<PathBuf>, &'static str> {
    let candidates = [
        nonempty_env("ELASTOS_IPFS_KUBO_PATH").map(PathBuf::from),
        Some(home.join("bin").join("kubo")),
        std::env::var_os("ELASTOS_CAPSULE_BIN_DIR").map(|dir| PathBuf::from(dir).join("kubo")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if candidate.is_file() {
            return Ok(Some(accept_helper(&candidate)?));
        }
    }
    Ok(None)
}

fn ipfs_state_files(home: &Path) -> Vec<PathBuf> {
    ["ipfs-coords.json", "ipfs-coords.tmp", "ipfs-startup.lock"]
        .into_iter()
        .chain([
            "ipfs-public-coords.json",
            "ipfs-public-coords.tmp",
            "ipfs-public-startup.lock",
        ])
        .map(|name| home.join(name))
        .collect()
}

fn import_temp(home: &Path) -> Option<PathBuf> {
    let temp = std::env::temp_dir();
    let temp = temp.canonicalize().ok()?;
    if home.starts_with(&temp) {
        None
    } else {
        Some(temp)
    }
}

fn helper_grants(helpers: &[PathBuf]) -> Result<(Vec<PathBuf>, Vec<PathBuf>), &'static str> {
    let mut trees = Vec::new();
    let mut literals = Vec::new();
    for helper in helpers {
        let parent = helper.parent().ok_or(CONFINEMENT_REFUSAL)?;
        if parent.file_name() == Some(std::ffi::OsStr::new("bin")) {
            match std::fs::symlink_metadata(parent) {
                Ok(meta) if meta.file_type().is_symlink() => return Err(CONFINEMENT_REFUSAL),
                Ok(meta) if meta.is_dir() => {
                    let tree = parent.to_path_buf();
                    if !trees.contains(&tree) {
                        trees.push(tree);
                    }
                    continue;
                }
                Ok(_) => return Err(CONFINEMENT_REFUSAL),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(CONFINEMENT_REFUSAL),
            }
        }
        literals.push(helper.clone());
    }
    Ok((trees, literals))
}

pub(super) fn materialize(role: &Role) -> Result<(), &'static str> {
    for dir in &role.private_dirs {
        ensure_private_dir(dir)?;
    }
    for dir in &role.writable_dirs {
        ensure_private_dir(dir)?;
    }
    for dir in role.socket_dirs.iter().chain(role.executable_trees.iter()) {
        if role.writable_dirs.contains(dir) || role.private_dirs.contains(dir) {
            continue;
        }
        if !dir.exists() {
            ensure_private_dir(dir)?;
        } else if !is_real_dir(dir)? {
            return Err(CONFINEMENT_REFUSAL);
        }
    }
    for file in role.files.iter().chain(role.read_files.iter()) {
        ensure_private_file(file)?;
    }
    Ok(())
}

fn ensure_private_dir(dir: &Path) -> Result<(), &'static str> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    let name = dir.file_name().ok_or(CONFINEMENT_REFUSAL)?;
    let parent = dir
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or(CONFINEMENT_REFUSAL)?;
    if !parent.exists() {
        std::fs::create_dir_all(parent).map_err(|_| CONFINEMENT_REFUSAL)?;
    }
    let c_name = std::ffi::CString::new(name.as_bytes()).map_err(|_| CONFINEMENT_REFUSAL)?;
    const FLAGS: libc::c_int = libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let parent_file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FLAGS)
        .open(parent)
        .map_err(|_| CONFINEMENT_REFUSAL)?;
    if unsafe { libc::mkdirat(parent_file.as_raw_fd(), c_name.as_ptr(), 0o700) } < 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(CONFINEMENT_REFUSAL);
        }
    }
    let fd = unsafe {
        libc::openat(
            parent_file.as_raw_fd(),
            c_name.as_ptr(),
            FLAGS | libc::O_RDONLY,
        )
    };
    if fd < 0 {
        return Err(CONFINEMENT_REFUSAL);
    }
    let directory = unsafe { std::fs::File::from_raw_fd(fd) };
    tighten(&directory, 0o700)
}

fn ensure_private_file(path: &Path) -> Result<(), &'static str> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    let name = path.file_name().ok_or(CONFINEMENT_REFUSAL)?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or(CONFINEMENT_REFUSAL)?;
    let c_name = std::ffi::CString::new(name.as_bytes()).map_err(|_| CONFINEMENT_REFUSAL)?;
    const FLAGS: libc::c_int = libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let parent_file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(parent)
        .map_err(|_| CONFINEMENT_REFUSAL)?;
    let fd = unsafe { libc::openat(parent_file.as_raw_fd(), c_name.as_ptr(), FLAGS, 0o600) };
    if fd < 0 {
        return Err(CONFINEMENT_REFUSAL);
    }
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    let metadata = file.metadata().map_err(|_| CONFINEMENT_REFUSAL)?;
    if !metadata.is_file() {
        return Err(CONFINEMENT_REFUSAL);
    }
    tighten(&file, 0o600)
}

fn tighten(file: &std::fs::File, mode: u32) -> Result<(), &'static str> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata().map_err(|_| CONFINEMENT_REFUSAL)?;
    if metadata.uid() != unsafe { libc::geteuid() } {
        return Err(CONFINEMENT_REFUSAL);
    }
    let current = metadata.mode() & 0o7777;
    if current != mode && unsafe { libc::fchmod(file.as_raw_fd(), mode as libc::mode_t) } < 0 {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(())
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(not(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
mod platform {
    use super::*;

    pub(super) fn build(_: &Path, _: Option<&Path>, _: &Role) -> Result<Command, &'static str> {
        Err(CONFINEMENT_REFUSAL)
    }
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn prepare_storage<T>(
    home: Option<&Path>,
    preflight: impl FnOnce() -> Result<T, &'static str>,
) -> Result<(T, Option<WebSpaceRoot>), &'static str> {
    let ready = preflight()?;
    let root = home
        .map(WebSpaceRoot::open)
        .transpose()
        .map_err(|_| CONFINEMENT_REFUSAL)?;
    Ok((ready, root))
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
struct WebSpaceRoot {
    #[cfg(target_os = "macos")]
    path: PathBuf,
    #[cfg(target_os = "linux")]
    directory: std::fs::File,
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
impl WebSpaceRoot {
    /// Walk from the canonical Home using directory descriptors. The Linux
    /// ruleset uses the same descriptor that passed the ownership check.
    fn open(home: &Path) -> std::io::Result<Self> {
        use std::{
            fs::{File, OpenOptions},
            os::{
                fd::{AsRawFd, FromRawFd},
                unix::fs::{MetadataExt, OpenOptionsExt},
            },
        };
        const FLAGS: libc::c_int = libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // Refuse a changed path instead of resolving it separately from Init.
        if home.canonicalize()? != home {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        let mut directory = OpenOptions::new()
            .read(true)
            .custom_flags(FLAGS)
            .open(home)?;
        for (component, private) in [
            (c"ElastOS", false),
            (c"SystemServices", false),
            (c"WebSpaces", true),
        ] {
            let parent = directory.as_raw_fd();
            if unsafe { libc::mkdirat(parent, component.as_ptr(), 0o700) } < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(error);
                }
            }
            let fd = unsafe { libc::openat(parent, component.as_ptr(), FLAGS | libc::O_RDONLY) };
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            directory = unsafe { File::from_raw_fd(fd) };
            let metadata = directory.metadata()?;
            // Landlock uses this inode. Check ownership and reject world
            // writes. Seatbelt uses paths, so it also rejects group writes.
            let forbidden = if cfg!(target_os = "linux") {
                0o002
            } else {
                0o022
            };
            if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & forbidden != 0 {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            if cfg!(target_os = "linux") && private && metadata.mode() & 0o7777 != 0o700 {
                // Older Homes created this leaf with the user's umask.
                if unsafe { libc::fchmod(directory.as_raw_fd(), 0o700) } < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                directory.sync_all()?;
            }
        }
        Ok(Self {
            #[cfg(target_os = "macos")]
            path: home.join("ElastOS/SystemServices/WebSpaces"),
            #[cfg(target_os = "linux")]
            directory,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, PermissionsExt},
    };

    struct TestHome(PathBuf);

    impl TestHome {
        fn new() -> Self {
            let template = std::env::temp_dir().join("elastos-webspace-XXXXXX");
            let mut template = std::ffi::CString::new(template.as_os_str().as_bytes())
                .unwrap()
                .into_bytes_with_nul();
            assert!(!unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) }.is_null());
            template.pop();
            let path = PathBuf::from(std::ffi::OsString::from_vec(template));
            Self(path.canonicalize().unwrap())
        }
    }

    impl Drop for TestHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn webspace_preflight_refusal_leaves_home_unchanged() {
        let home = TestHome::new();
        let result = prepare_storage(Some(&home.0), || Err::<(), _>(CONFINEMENT_REFUSAL));
        assert!(matches!(result, Err(CONFINEMENT_REFUSAL)));
        assert!(!home.0.join("ElastOS").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn webspace_tightens_the_legacy_leaf_in_place() {
        let home = TestHome::new();
        let root = WebSpaceRoot::open(&home.0).unwrap();
        let leaf = home.0.join("ElastOS/SystemServices/WebSpaces");
        let table = leaf.join("mounts.json");
        std::fs::write(&table, b"[]").unwrap();
        let inode = root.directory.metadata().unwrap().ino();
        for mode in [0o755, 0o775, 0o2775] {
            std::fs::set_permissions(&leaf, std::fs::Permissions::from_mode(mode)).unwrap();
            let upgraded = WebSpaceRoot::open(&home.0).unwrap();
            let metadata = upgraded.directory.metadata().unwrap();
            assert_eq!(metadata.mode() & 0o7777, 0o700, "legacy mode {mode:o}");
            assert_eq!(metadata.ino(), inode);
            assert_eq!(std::fs::read(&table).unwrap(), b"[]");
        }
    }

    #[test]
    fn webspace_keeps_shared_parent_modes_and_creates_private_leaf() {
        let home = TestHome::new();
        let shared = home.0.join("ElastOS/SystemServices");
        std::fs::create_dir_all(&shared).unwrap();
        let shared_mode = if cfg!(target_os = "linux") {
            0o775
        } else {
            0o755
        };
        for dir in [shared.as_path(), shared.parent().unwrap()] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(shared_mode)).unwrap();
        }
        let _root = WebSpaceRoot::open(&home.0).unwrap();
        assert_eq!(shared.metadata().unwrap().mode() & 0o777, shared_mode);
        let leaf = shared.join("WebSpaces");
        assert_eq!(leaf.metadata().unwrap().mode() & 0o077, 0);
        #[cfg(target_os = "linux")]
        assert_eq!(
            _root.directory.metadata().unwrap().ino(),
            leaf.metadata().unwrap().ino()
        );
        let forbidden_mode = if cfg!(target_os = "linux") {
            0o777
        } else {
            0o770
        };
        std::fs::set_permissions(&leaf, std::fs::Permissions::from_mode(forbidden_mode)).unwrap();
        assert!(WebSpaceRoot::open(&home.0).is_err());
    }

    #[test]
    fn exit_plan_rejects_a_relative_or_quoted_socket() {
        let refusal = |path: &str| {
            assert_eq!(
                FencePlan::exit(vec![PathBuf::from(path)]).err(),
                Some(CONFINEMENT_REFUSAL),
                "{path}"
            );
        };
        refusal("run/adapter.sock");
        refusal("/tmp/quote\".sock");
        refusal("/tmp/back\\slash.sock");
        refusal("/tmp/new\nline.sock");
    }

    #[test]
    fn browser_root_rejects_tmp_and_a_home_that_holds_the_device_key() {
        let home = TestHome::new();
        std::fs::create_dir_all(home.0.join("identity")).unwrap();
        std::fs::write(home.0.join("identity/device.key"), b"private").unwrap();
        assert_eq!(
            FencePlan::browser_engine(Vec::new(), Vec::new(), vec![home.0.clone()]).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        for root in ["/", "/tmp", "/private/tmp", "/var/tmp", "/private/var/tmp"] {
            assert_eq!(
                FencePlan::browser_engine(Vec::new(), Vec::new(), vec![PathBuf::from(root)]).err(),
                Some(CONFINEMENT_REFUSAL),
                "{root}"
            );
        }
    }

    #[test]
    fn ipfs_plan_rejects_a_symlinked_home_and_keeps_secrets_out_of_the_grant() {
        let home = TestHome::new();
        let link = home.0.join("link");
        std::os::unix::fs::symlink(&home.0, &link).unwrap();
        assert_eq!(FencePlan::ipfs(link).err(), Some(CONFINEMENT_REFUSAL));
        let plan = FencePlan::ipfs(home.0.clone()).unwrap();
        let role = plan.role().unwrap();
        assert!(role.writable_dirs.contains(&home.0.join("ipfs-repo")));
        assert!(!role.writable_dirs.contains(&home.0));
        assert_eq!(role.read_dirs.contains(&home.0), cfg!(target_os = "macos"));
        assert!(role.files.contains(&home.0.join("ipfs-coords.json")));
        assert!(role.denies.contains(&home.0.join("identity/device.key")));
    }

    #[test]
    fn content_block_graph_reads_only_the_coord_inodes_and_loopback() {
        let home = TestHome::new();
        let link = home.0.join("link");
        std::os::unix::fs::symlink(&home.0, &link).unwrap();
        assert_eq!(
            FencePlan::content_block_graph(link).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        assert_eq!(
            FencePlan::content_block_graph(home.0.join("missing")).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        std::os::unix::fs::symlink("elsewhere", home.0.join("ipfs-coords.json")).unwrap();
        assert_eq!(
            FencePlan::content_block_graph(home.0.clone()).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        std::fs::remove_file(home.0.join("ipfs-coords.json")).unwrap();
        let plan = FencePlan::content_block_graph(home.0.clone()).unwrap();
        let role = plan.role().unwrap();
        assert_eq!(role.network, Network::Loopback);
        assert!(role.read_files.contains(&home.0.join("ipfs-coords.json")));
        assert!(role.read_files.contains(&home.0.join("ipfs-coords.tmp")));
        assert!(!role.files.contains(&home.0.join("ipfs-coords.json")));
        assert!(!role.writable_dirs.contains(&home.0));
        assert!(role.read_dirs.is_empty());
        assert!(role.denies.contains(&home.0.join("identity/device.key")));
        assert!(role
            .deny_trees
            .contains(&home.0.join("ElastOS/SystemServices/Wallet")));
    }

    #[test]
    fn media_plan_keeps_the_tools_outside_staging_and_off_the_network() {
        let home = TestHome::new();
        let staging = home.0.join("staging");
        let tools = home.0.join("tools");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::create_dir_all(&tools).unwrap();
        let ffmpeg = tools.join("ffmpeg");
        let ffprobe = tools.join("ffprobe");
        std::fs::write(&ffmpeg, b"tool").unwrap();
        std::fs::write(&ffprobe, b"tool").unwrap();
        assert_eq!(
            FencePlan::media(PathBuf::from("staging"), ffmpeg.clone(), ffprobe.clone()).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        for root in ["/", "/tmp", "/private/tmp"] {
            assert_eq!(
                FencePlan::media(PathBuf::from(root), ffmpeg.clone(), ffprobe.clone()).err(),
                Some(CONFINEMENT_REFUSAL),
                "{root}"
            );
        }
        std::fs::create_dir_all(home.0.join("identity")).unwrap();
        std::fs::write(home.0.join("identity/device.key"), b"private").unwrap();
        assert_eq!(
            FencePlan::media(home.0.clone(), ffmpeg.clone(), ffprobe.clone()).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        let inside = staging.join("ffmpeg");
        std::fs::write(&inside, b"tool").unwrap();
        assert_eq!(
            FencePlan::media(staging.clone(), inside, ffprobe.clone()).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        assert_eq!(
            FencePlan::media(staging.clone(), ffmpeg.clone(), tools.join("missing")).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        let plan = FencePlan::media(staging.clone(), ffmpeg.clone(), ffprobe.clone()).unwrap();
        let role = plan.role().unwrap();
        assert_eq!(role.network, Network::None);
        assert!(role.children);
        assert!(role.executables.contains(&ffmpeg.canonicalize().unwrap()));
        assert!(role.executables.contains(&ffprobe.canonicalize().unwrap()));
        assert_eq!(role.writable_dirs, vec![staging.canonicalize().unwrap()]);
        assert!(role.read_files.is_empty());
        assert!(role.sockets.is_empty());
    }

    #[test]
    fn availability_plan_is_outbound_network_without_a_home_path() {
        let plan = FencePlan::availability();
        let role = plan.role().unwrap();
        assert_eq!(role.network, Network::Exit);
        assert!(!role.children);
        assert!(role.writable_dirs.is_empty());
        assert!(role.read_dirs.is_empty());
        assert!(role.files.is_empty());
        assert!(role.read_files.is_empty());
        assert!(role.sockets.is_empty());
        assert!(role.executables.is_empty());
    }

    fn owner_only(path: &Path) {
        std::fs::create_dir_all(path).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn custody_plan_grants_only_owner_only_roots_inside_the_home() {
        let home = TestHome::new();
        let base = home.0.join("pool-roots");
        let inactive = base.join("inactive");
        let pool = base.join(format!("pools/{}", "ab".repeat(32)));
        let other = base.join("other");
        owner_only(&inactive);
        owner_only(&pool);
        owner_only(&other);
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755)).unwrap();
        let names = vec!["inactive".to_string(), format!("pools/{}", "ab".repeat(32))];
        let plan = FencePlan::custody(home.0.clone(), base.clone(), Some(names)).unwrap();
        let role = plan.role().unwrap();
        assert_eq!(role.network, Network::None);
        assert!(!role.children);
        assert!(role
            .existing_writes
            .contains(&inactive.canonicalize().unwrap()));
        assert!(role.existing_writes.contains(&pool.canonicalize().unwrap()));
        assert!(!role.existing_writes.contains(&other));
        assert!(!role.existing_writes.contains(&base));
        assert!(!role.existing_writes.contains(&home.0));
        assert!(role.writable_dirs.is_empty());
        assert!(role.denies.contains(&home.0.join("identity/device.key")));
        assert!(role
            .deny_trees
            .contains(&home.0.join("ElastOS/SystemServices/Wallet")));
        let legacy = FencePlan::custody(home.0.clone(), inactive.clone(), None).unwrap();
        assert_eq!(
            legacy.role().unwrap().existing_writes,
            vec![inactive.canonicalize().unwrap()]
        );
        std::os::unix::fs::symlink(&inactive, base.join("linked")).unwrap();
        assert_eq!(
            FencePlan::custody(home.0.clone(), base.join("linked"), None).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        assert_eq!(
            FencePlan::custody(home.0.clone(), home.0.clone(), None).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        assert_eq!(
            FencePlan::custody(
                home.0.clone(),
                base.clone(),
                Some(vec!["../inactive".to_string()])
            )
            .err(),
            Some(CONFINEMENT_REFUSAL)
        );
    }

    #[test]
    fn protect_plan_has_no_path_and_no_network() {
        let plan = FencePlan::protect();
        let role = plan.role().unwrap();
        assert_eq!(role.network, Network::None);
        assert!(!role.children);
        assert!(role.existing_writes.is_empty());
        assert!(role.writable_dirs.is_empty());
        assert!(role.read_dirs.is_empty());
        assert!(role.required_read_dirs.is_empty());
        assert!(role.files.is_empty());
        assert!(role.read_files.is_empty());
        assert!(role.executables.is_empty());
        assert!(role.sockets.is_empty());
        assert!(role.preserved_env.is_empty());
    }

    #[test]
    fn tunnel_plan_grants_one_cloudflared_and_outbound_network() {
        let home = TestHome::new();
        let tool = home.0.join("cloudflared");
        std::fs::write(&tool, b"tool").unwrap();
        let missing = home.0.join("missing");
        assert_eq!(
            FencePlan::tunnel(&home.0.join("tunnel-provider"), Some(missing.as_path())).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        assert_eq!(
            FencePlan::tunnel(
                &home.0.join("tunnel-provider"),
                Some(Path::new("cloudflared"))
            )
            .err(),
            Some(CONFINEMENT_REFUSAL)
        );
        let plan =
            FencePlan::tunnel(&home.0.join("tunnel-provider"), Some(tool.as_path())).unwrap();
        let role = plan.role().unwrap();
        let canonical = tool.canonicalize().unwrap();
        assert_eq!(role.network, Network::Exit);
        assert!(role.children);
        assert_eq!(role.executables, vec![canonical.clone()]);
        assert_eq!(
            role.preserved_env,
            vec![("ELASTOS_CLOUDFLARED_BIN", canonical)]
        );
        assert!(role.existing_writes.is_empty());
        assert!(role.read_dirs.is_empty());
        assert!(role.sockets.is_empty());
        let absent = resolve_cloudflared_from(
            &home.0.join("empty-dir/empty-provider"),
            None,
            |_| None,
            Some(home.0.join("empty-path").into()),
        )
        .unwrap();
        assert!(absent.is_none());
        let sibling = home.0.join("bin-dir/cloudflared");
        std::fs::create_dir_all(sibling.parent().unwrap()).unwrap();
        std::fs::write(&sibling, b"tool").unwrap();
        let found = resolve_cloudflared_from(
            &home.0.join("bin-dir/tunnel-provider"),
            None,
            |_| None,
            None,
        )
        .unwrap();
        assert_eq!(found, Some(sibling.canonicalize().unwrap()));
    }

    #[test]
    fn site_plan_reads_only_the_site_root_and_binds_loopback() {
        let home = TestHome::new();
        std::fs::create_dir_all(home.0.join("identity")).unwrap();
        std::fs::write(home.0.join("identity/device.key"), b"private").unwrap();
        assert_eq!(
            FencePlan::site(home.0.clone()).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        for root in ["/", "/tmp", "/private/tmp"] {
            assert_eq!(
                FencePlan::site(PathBuf::from(root)).err(),
                Some(CONFINEMENT_REFUSAL),
                "{root}"
            );
        }
        let site = home.0.join("site");
        std::fs::create_dir_all(&site).unwrap();
        std::os::unix::fs::symlink(&site, home.0.join("link")).unwrap();
        assert_eq!(
            FencePlan::site(home.0.join("link")).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        let plan = FencePlan::site(site.clone()).unwrap();
        let role = plan.role().unwrap();
        assert_eq!(role.network, Network::LoopbackBind);
        assert_eq!(role.required_read_dirs, vec![site.canonicalize().unwrap()]);
        assert!(role.read_dirs.is_empty());
        assert!(role.existing_writes.is_empty());
        assert!(role.writable_dirs.is_empty());
        assert!(!role.children);
        assert!(role.executables.is_empty());
        assert_eq!(
            plan.site_root(),
            Some(site.canonicalize().unwrap().as_path())
        );
    }
}
