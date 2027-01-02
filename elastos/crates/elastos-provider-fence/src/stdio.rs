//! Plain bridge policies. Each plan grants only the resources its role needs.

use crate::{check_test_confinement_available, CONFINEMENT_REFUSAL};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
mod calls;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod linux;
#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(super) use calls::*;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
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

#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
enum ScriptRole {
    Shell,
    BrowserWithNode,
}

/// Paths a role may use. Directory creation happens only after the host
/// confinement check has succeeded.
#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
#[derive(Debug, Default)]
pub(super) struct Role {
    pub network: Network,
    /// The storage helper, which runs a storage engine of its own.
    pub storage: bool,
    pub children: bool,
    #[cfg(target_os = "linux")]
    script: Option<ScriptRole>,
    /// Thread creation (`clone` with `CLONE_THREAD`) without process children.
    pub threads: bool,
    pub sockets: Vec<PathBuf>,
    pub socket_dirs: Vec<PathBuf>,
    pub executables: Vec<PathBuf>,
    pub executable_trees: Vec<PathBuf>,
    pub writable_dirs: Vec<PathBuf>,
    /// Folders with one subfolder per operation, which the provider may enter
    /// and may not list. Linux withholds the right to list there and below;
    /// macOS denies it for the folder itself.
    pub unlisted_dirs: Vec<PathBuf>,
    /// Directories that already exist. The plan grants write and does not
    /// create them or change their mode.
    pub existing_writes: Vec<PathBuf>,
    pub read_dirs: Vec<PathBuf>,
    /// Trees whose names the role may stat. It may not list or open anything
    /// there. Linux adds no rule: a Landlock rule on a directory covers every
    /// directory below it.
    pub metadata_dirs: Vec<PathBuf>,
    /// Directory inodes the role may stat. A literal metadata grant, not a
    /// grant of the children. Linux stat is not a Landlock check, so the
    /// Linux plan records these paths and does not add a directory rule.
    pub metadata_literals: Vec<PathBuf>,
    /// Directories that already exist. The plan grants read and refuses to
    /// start when one is missing.
    pub required_read_dirs: Vec<PathBuf>,
    pub files: Vec<PathBuf>,
    /// Regular files the role may read and may not create or replace.
    pub read_files: Vec<PathBuf>,
    /// An existing path the profile may read. Materialize leaves it alone:
    /// the macOS shell selector is a symlink, and tightening it would change
    /// a system file.
    pub literal_reads: Vec<PathBuf>,
    pub denies: Vec<PathBuf>,
    pub deny_trees: Vec<PathBuf>,
    /// Directories created for the role and not granted as writable trees.
    pub private_dirs: Vec<PathBuf>,
    /// Values set after the profile clears the process environment.
    pub preserved_env: Vec<(&'static str, PathBuf)>,
    /// The terminal the owner is already using. Reads, writes and mode
    /// changes only: typing into it on the owner's behalf stays denied.
    pub terminal: Option<PathBuf>,
    /// Host devices a capability probe may open. Linux only.
    #[cfg(target_os = "linux")]
    pub devices: Vec<PathBuf>,
    /// A helper that is an ordinary program, not a protocol provider.
    #[cfg(target_os = "linux")]
    pub program: bool,
    /// A native provider with only its pipes, which may tighten itself.
    #[cfg(target_os = "linux")]
    pub tightens: bool,
}

#[derive(Debug)]
pub struct ExitPlan;

#[derive(Debug)]
pub struct IpfsPlan {
    home: PathBuf,
    /// One release snapshot the publisher asked the provider to read.
    import: Option<PathBuf>,
    kubo: Option<PathBuf>,
    public: bool,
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

/// What one Runtime-run helper program may use besides its own executable.
/// A path that is missing is not granted. A path that reaches a Home secret
/// refuses the start.
#[derive(Debug, Default)]
pub struct HelperGrants {
    /// TCP to this computer only.
    pub loopback: bool,
    pub terminal: Option<PathBuf>,
    pub executables: Vec<PathBuf>,
    pub reads: Vec<PathBuf>,
    pub write_dirs: Vec<PathBuf>,
    pub devices: Vec<PathBuf>,
}

#[derive(Debug)]
pub struct HelperPlan {
    home: Option<PathBuf>,
    grants: HelperGrants,
    /// The granted paths as the caller wrote them. A link on the way to one
    /// has to be readable as a link; what it leads to is no grant.
    named: Vec<PathBuf>,
}

#[derive(Debug)]
pub struct VmHostPlan {
    home: PathBuf,
    sockets: Vec<PathBuf>,
    roots: Vec<PathBuf>,
}

#[derive(Debug)]
pub enum FencePlan {
    StdioOnly,
    /// One setup, probe or terminal program the Runtime runs itself.
    Helper(HelperPlan),
    /// The Browser engine when it runs its own virtual machine on this Home.
    VmHost(VmHostPlan),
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
    /// The provider starts the checked copy of a program, which is beside its
    /// own copy. The plan then allows that copy and not the installed file.
    pub fn start_checked_copy(&mut self, name: &str, copy: PathBuf) {
        match (self, name) {
            (Self::Ipfs(plan), "kubo") => plan.kubo = Some(copy),
            (Self::Tunnel(plan), "cloudflared") => plan.cloudflared = Some(copy),
            (Self::Media(plan), "ffmpeg") => plan.ffmpeg = copy,
            (Self::Media(plan), "ffprobe") => plan.ffprobe = copy,
            _ => {}
        }
    }

    /// Unix socket paths named by the Exit configuration. Exit echoes those
    /// paths and does not bind them, so the plan checks their shape and
    /// grants no socket and no socket directory.
    pub fn exit(sockets: Vec<PathBuf>) -> Result<Self, &'static str> {
        for socket in &sockets {
            accept_socket_shape(socket)?;
        }
        Ok(Self::Exit(ExitPlan))
    }

    /// The canonical Home. The private plan grants the private repository,
    /// the coord directory, the startup lock, kubo when it is installed
    /// there, and loopback plus swarm. It does not create the public
    /// repository or a coord file.
    pub fn ipfs(home: PathBuf) -> Result<Self, &'static str> {
        Self::ipfs_role(home, false)
    }

    /// The public store. The plan grants `ipfs-public/` so the provider can
    /// create the repo and the coord file itself. A legacy public repo that
    /// already exists keeps that directory. Its coord and lock are files in
    /// the Home root, granted on their own inodes even after Runtime has
    /// deleted them. The Home directory itself is not writable.
    pub fn ipfs_public(home: PathBuf) -> Result<Self, &'static str> {
        Self::ipfs_role(home, true)
    }

    /// The private store plus one owner-only snapshot folder it may read.
    pub fn ipfs_import(home: PathBuf, import: PathBuf) -> Result<Self, &'static str> {
        let import = owner_only_directory(&import)?.ok_or(CONFINEMENT_REFUSAL)?;
        refuse_home_secret(&canonical_directory(&home)?, &import)?;
        let mut plan = Self::ipfs_role(home, false)?;
        if let Self::Ipfs(plan) = &mut plan {
            plan.import = Some(import);
        }
        Ok(plan)
    }

    fn ipfs_role(home: PathBuf, public: bool) -> Result<Self, &'static str> {
        let home = canonical_home(&home)?;
        if !public {
            migrate_private_coord(&home)?;
        }
        let kubo = installed_kubo(&home)?;
        Ok(Self::Ipfs(IpfsPlan {
            home,
            import: None,
            kubo,
            public,
        }))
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
            let root = resolve_root_once(&root)?;
            accept_writable_root(&root)?;
            accepted_roots.push(root);
        }
        Ok(Self::BrowserEngine(BrowserEnginePlan {
            helpers: accepted_helpers,
            sockets: accepted_sockets,
            roots: accepted_roots,
        }))
    }

    /// The Browser engine and the virtual machine it runs beside `home`.
    pub fn vm_host(
        home: &Path,
        sockets: Vec<PathBuf>,
        roots: Vec<PathBuf>,
    ) -> Result<Self, &'static str> {
        let Self::BrowserEngine(checked) = Self::browser_engine(Vec::new(), sockets, roots)? else {
            return Err(CONFINEMENT_REFUSAL);
        };
        Ok(Self::VmHost(VmHostPlan {
            home: canonical_directory(home)?,
            sockets: checked.sockets,
            roots: checked.roots,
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
        let coord_dir = home.join("ipfs-coord");
        reject_symlink(&coord_dir)?;
        if coord_dir.exists() && !is_real_dir(&coord_dir)? {
            return Err(CONFINEMENT_REFUSAL);
        }
        let coord = coord_dir.join("coords.json");
        reject_symlink(&coord)?;
        Ok(Self::ContentBlockGraph(ContentBlockGraphPlan {
            home,
            coord,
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
    /// is not a file refuses the start. With no configured path, the plan looks
    /// only beside the provider and in the selected Home, never in the user's
    /// PATH, and grants nothing when that finds no file, so the provider can
    /// still answer init.
    pub fn tunnel(provider: &Path, configured: Option<&Path>) -> Result<Self, &'static str> {
        let cloudflared = resolve_cloudflared(provider, configured)?;
        Ok(Self::Tunnel(TunnelPlan { cloudflared }))
    }

    /// The canonical site root. It is read-only. A Home is refused: the
    /// device key, the Wallet tree, or `runtime-coords.json` marks one.
    pub fn site(root: PathBuf) -> Result<Self, &'static str> {
        let root = canonical_directory(&root)?;
        accept_writable_root(&root)?;
        if root.join("runtime-coords.json").exists() {
            return Err(CONFINEMENT_REFUSAL);
        }
        Ok(Self::Site(SitePlan { root }))
    }

    /// A program that speaks no provider protocol. `home` is the deny anchor;
    /// it is not a grant.
    pub fn helper(home: Option<&Path>, mut grants: HelperGrants) -> Result<Self, &'static str> {
        let home = home.map(canonical_directory).transpose()?;
        let checked = |paths: Vec<PathBuf>| -> Result<Vec<PathBuf>, &'static str> {
            let mut accepted = Vec::new();
            for path in paths {
                plain_absolute(&path)?;
                match path.canonicalize() {
                    Ok(real) => {
                        plain_absolute(&real)?;
                        if let Some(home) = &home {
                            refuse_home_secret(home, &real)?;
                        }
                        accepted.push(real);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return Err(CONFINEMENT_REFUSAL),
                }
            }
            Ok(accepted)
        };
        let named = grants
            .reads
            .iter()
            .chain(&grants.write_dirs)
            .cloned()
            .collect();
        let write_dirs = grants.write_dirs.len();
        grants.write_dirs = checked(grants.write_dirs)?;
        if grants.write_dirs.len() != write_dirs {
            return Err(CONFINEMENT_REFUSAL);
        }
        for dir in &grants.write_dirs {
            accept_writable_root(dir)?;
            if !is_real_dir(dir)? {
                return Err(CONFINEMENT_REFUSAL);
            }
        }
        grants.reads = checked(grants.reads)?;
        grants.executables = checked(grants.executables)?;
        grants.devices = checked(grants.devices)?;
        grants.terminal = checked(grants.terminal.into_iter().collect())?.pop();
        Ok(Self::Helper(HelperPlan {
            home,
            grants,
            named,
        }))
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
        #[cfg(not(any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        {
            let _ = self;
            Err(CONFINEMENT_REFUSAL)
        }
        #[cfg(any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        {
            // Seatbelt compares real paths, and a private copy lives under the
            // `/var` link. Linux may hold the program only by descriptor.
            #[cfg(target_os = "macos")]
            let executable = &executable.canonicalize().map_err(|_| CONFINEMENT_REFUSAL)?;
            if let Self::VmHost(plan) = &self {
                return plan.command(executable);
            }
            let home = match &self {
                Self::WebSpace(home) => Some(home.as_path()),
                _ => None,
            };
            let mut role = self.role()?;
            if matches!(self, Self::Helper(_)) {
                // A signature check of the program itself resolves its folders.
                push_path_ancestors(&mut role.metadata_literals, executable);
            }
            let script = apply_script_profile(&mut role, executable)?;
            #[cfg(target_os = "linux")]
            if script {
                role.script = Some(
                    if matches!(self, Self::BrowserEngine(_))
                        && (role.executables.iter().any(|path| path.ends_with("node"))
                            || linux::uses_system_node(&role))
                    {
                        ScriptRole::BrowserWithNode
                    } else {
                        ScriptRole::Shell
                    },
                );
            }
            #[cfg(target_os = "linux")]
            let mut command = linux::build(executable, home, &role)?;
            #[cfg(target_os = "macos")]
            let mut command = macos::build(executable, home, &role)?;
            // The launching process's folder is outside the box: a program that
            // asks where it is, such as Node, would stop there. So would one
            // that starts in a folder it may not list.
            let folder = role
                .existing_writes
                .iter()
                .find(|dir| dir.is_dir() && !role.unlisted_dirs.contains(dir));
            command.current_dir(match folder {
                Some(dir) if script => dir.as_path(),
                _ => Path::new("/"),
            });
            Ok(command)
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
    fn role(&self) -> Result<Role, &'static str> {
        let mut role = Role::default();
        match self {
            Self::StdioOnly => {
                #[cfg(target_os = "linux")]
                {
                    role.tightens = true;
                }
            }
            Self::WebSpace(_) => {}
            Self::VmHost(_) => return Err(CONFINEMENT_REFUSAL),
            Self::Helper(plan) => {
                let grants = &plan.grants;
                if grants.loopback {
                    role.network = Network::Loopback;
                }
                role.threads = true;
                role.children = !grants.executables.is_empty();
                role.executables = grants.executables.clone();
                role.existing_writes = grants.write_dirs.clone();
                for path in &grants.reads {
                    if path.is_dir() {
                        role.required_read_dirs.push(path.clone());
                    } else {
                        role.literal_reads.push(path.clone());
                    }
                }
                for path in grants.reads.iter().chain(&grants.write_dirs) {
                    push_path_ancestors(&mut role.metadata_literals, path);
                }
                for path in &plan.named {
                    push_unique(&mut role.metadata_literals, path.clone());
                    push_path_ancestors(&mut role.metadata_literals, path);
                }
                role.terminal = grants.terminal.clone();
                #[cfg(target_os = "linux")]
                {
                    role.program = true;
                    role.devices = grants.devices.clone();
                }
                if let Some(home) = &plan.home {
                    push_home_denies(&mut role, home);
                }
            }
            Self::Exit(_) => {
                role.network = Network::Exit;
            }
            Self::Ipfs(plan) => {
                // The Home's own store never talks to another computer: its
                // engine runs offline. Only the public store does.
                role.network = if plan.public {
                    Network::Ipfs
                } else {
                    Network::LoopbackBind
                };
                role.storage = true;
                push_path_ancestors(&mut role.metadata_literals, &plan.home);
                role.preserved_env
                    .push(("ELASTOS_DATA_DIR", plan.home.clone()));
                role.children = plan.kubo.is_some();
                if let Some(kubo) = &plan.kubo {
                    role.executables.push(kubo.clone());
                    // At its first start the storage engine looks for the
                    // computer's optional list of blocked content, and stops
                    // unless it may see that there is none.
                    let etc = if cfg!(target_os = "macos") {
                        role.metadata_literals.push("/etc".into());
                        "/private/etc/ipfs/denylists"
                    } else {
                        "/etc/ipfs/denylists"
                    };
                    push_path_ancestors(&mut role.metadata_literals, Path::new(etc));
                    role.read_dirs.push(etc.into());
                }
                if plan.public {
                    role.writable_dirs = vec![plan.home.join("ipfs-public")];
                    let legacy_repo = plan.home.join("ipfs-public-repo");
                    if legacy_repo.is_dir() {
                        role.existing_writes.push(legacy_repo);
                        // clear_public_kubo deletes these before the plan is
                        // built. A directory grant on the Home would cover the
                        // device key, so each file is created on its own inode.
                        role.files.push(plan.home.join("ipfs-public-coords.json"));
                        role.files.push(plan.home.join("ipfs-public-startup.lock"));
                    }
                } else {
                    role.writable_dirs =
                        vec![plan.home.join("ipfs-repo"), plan.home.join("ipfs-coord")];
                    role.files.push(plan.home.join("ipfs-startup.lock"));
                    // The provider passes through the Home to its own folders.
                    // It gets no right to list the Home.
                    role.metadata_dirs.push(plan.home.clone());
                    // The provider reads what Home hands over and the models it
                    // is preparing, and writes what Home asked it to fetch.
                    let (read, write) = (plan.home.join("ipfs-in"), plan.home.join("ipfs-out"));
                    role.unlisted_dirs = vec![read.clone(), write.clone()];
                    role.read_dirs.push(read);
                    role.existing_writes.push(write);
                    role.read_dirs.push(plan.home.join("model-preparation"));
                    role.required_read_dirs.extend(plan.import.clone());
                }
                push_home_denies(&mut role, &plan.home);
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
                let dir = plan
                    .coord
                    .parent()
                    .ok_or(CONFINEMENT_REFUSAL)?
                    .to_path_buf();
                role.private_dirs.push(dir.clone());
                role.read_dirs.push(dir);
                push_home_denies(&mut role, &plan.home);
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
                for root in &plan.roots {
                    push_path_ancestors(&mut role.metadata_literals, root);
                }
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
                role.threads = true;
                role.required_read_dirs.push(plan.root.clone());
            }
        }
        Ok(role)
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
fn push_path_ancestors(paths: &mut Vec<PathBuf>, start: &Path) {
    let mut ancestor = start.parent();
    while let Some(dir) = ancestor {
        if dir.as_os_str().is_empty() {
            break;
        }
        if !paths.iter().any(|path| path.as_path() == dir) {
            paths.push(dir.to_path_buf());
        }
        if dir == Path::new("/") {
            break;
        }
        ancestor = dir.parent();
    }
}

/// A `#!` provider stays inside the same plan. The interpreter and the
/// scratch directories named in the script are added to that plan. An
/// interpreter outside `/bin` and `/usr/bin` refuses the start. A directory
/// that holds the Home, its device key, or a source tree is not writable.
#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn apply_script_profile(role: &mut Role, executable: &Path) -> Result<bool, &'static str> {
    let mut file = std::fs::File::open(executable).map_err(|_| CONFINEMENT_REFUSAL)?;
    let mut buf = vec![0u8; 65_536];
    let n = std::io::Read::read(&mut file, &mut buf).map_err(|_| CONFINEMENT_REFUSAL)?;
    if n == 0 || !buf[..n].starts_with(b"#!") {
        return Ok(false);
    }
    // Every shipped helper is a native program. Only a test build runs script
    // stand-ins, whose text names the folders they use.
    if !cfg!(any(test, feature = "test-hooks")) {
        return Err(CONFINEMENT_REFUSAL);
    }
    if n == buf.len() {
        let mut extra = [0u8; 1];
        if std::io::Read::read(&mut file, &mut extra).map_err(|_| CONFINEMENT_REFUSAL)? == 1 {
            return Err(CONFINEMENT_REFUSAL);
        }
    }
    let text = std::str::from_utf8(&buf[..n]).map_err(|_| CONFINEMENT_REFUSAL)?;
    let (shebang, body) = text.split_once('\n').unwrap_or((text, ""));
    let interpreter = shell_interpreter(shebang)?;
    grant_shell_interpreter(role, &interpreter);
    role.children = true;
    if !role.preserved_env.iter().any(|(name, _)| *name == "PATH") {
        role.preserved_env
            .push(("PATH", PathBuf::from("/bin:/usr/bin")));
    }
    for helper in [
        "cat", "sleep", "touch", "mv", "rm", "mkdir", "cp", "sed", "python3",
    ] {
        if !mentions_command(body, helper) {
            continue;
        }
        let Some(binary) = helper_binary(helper) else {
            return Err(CONFINEMENT_REFUSAL);
        };
        push_unique(&mut role.executables, binary);
    }
    for path in absolute_paths(text) {
        grant_script_path(role, &path);
    }
    Ok(true)
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn shell_interpreter(shebang: &str) -> Result<PathBuf, &'static str> {
    let rest = shebang
        .trim_end_matches('\r')
        .strip_prefix("#!")
        .ok_or(CONFINEMENT_REFUSAL)?
        .trim();
    let mut parts = rest.split_whitespace();
    let program = parts.next().ok_or(CONFINEMENT_REFUSAL)?;
    if let Some(argument) = parts.next() {
        if argument.contains('/') || parts.next().is_some() {
            return Err(CONFINEMENT_REFUSAL);
        }
    }
    let path = Path::new(program);
    // A test stand-in may name its shell through a link of its own.
    let shell = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            path.canonicalize().map_err(|_| CONFINEMENT_REFUSAL)?
        }
        _ => path.to_path_buf(),
    };
    let parent = shell.parent().ok_or(CONFINEMENT_REFUSAL)?;
    if parent != Path::new("/bin") && parent != Path::new("/usr/bin") {
        return Err(CONFINEMENT_REFUSAL);
    }
    let name = shell.file_name().ok_or(CONFINEMENT_REFUSAL)?;
    if name != "sh" && name != "bash" && name != "dash" {
        return Err(CONFINEMENT_REFUSAL);
    }
    if !path.is_file() {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(path.to_path_buf())
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn grant_shell_interpreter(role: &mut Role, interpreter: &Path) {
    push_unique(&mut role.executables, interpreter.to_path_buf());
    let real = std::fs::canonicalize(interpreter).unwrap_or_else(|_| interpreter.to_path_buf());
    if real.as_path() != interpreter && is_real_file(&real).unwrap_or(false) {
        push_unique(&mut role.executables, real.clone());
    }
    // macOS /bin/sh reads a selector and execs bash or dash. The selector
    // file is one inode. Its ancestors are metadata only.
    let sh = Some(std::ffi::OsStr::new("sh"));
    if interpreter.file_name() == sh || real.file_name() == sh {
        for variant in ["/bin/bash", "/usr/bin/bash", "/bin/dash", "/usr/bin/dash"] {
            let path = PathBuf::from(variant);
            if is_real_file(&path).unwrap_or(false) {
                push_unique(&mut role.executables, path);
            }
        }
        let select = Path::new("/private/var/select/sh");
        if std::fs::symlink_metadata(select).is_ok() {
            push_unique(&mut role.literal_reads, select.to_path_buf());
            push_path_ancestors(&mut role.metadata_literals, select);
        }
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
fn grant_python_runtime(role: &mut Role, python: &Path) {
    // macOS python consults this selector before its own prefix. A denied
    // lookup is not "absent", so the start stops. Metadata lets a missing
    // selector return the real error.
    for select in [
        "/var/select/developer_dir",
        "/private/var/select/developer_dir",
    ] {
        let select = Path::new(select);
        if std::fs::symlink_metadata(select).is_ok() {
            push_unique(&mut role.literal_reads, select.to_path_buf());
        } else {
            push_unique(&mut role.metadata_literals, select.to_path_buf());
        }
        push_path_ancestors(&mut role.metadata_literals, select);
    }
    let tools = Path::new("/Library/Developer/CommandLineTools");
    if std::fs::symlink_metadata(tools)
        .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
    {
        push_unique(&mut role.read_dirs, tools.to_path_buf());
        push_path_ancestors(&mut role.metadata_literals, tools);
        if !role
            .preserved_env
            .iter()
            .any(|(name, _)| *name == "DEVELOPER_DIR")
        {
            role.preserved_env
                .push(("DEVELOPER_DIR", tools.to_path_buf()));
        }
        let forwarded = tools.join("usr/bin/python3");
        if let Ok(real) = std::fs::canonicalize(&forwarded) {
            if is_real_file(&real).unwrap_or(false) {
                if let Some(version) = real.parent().and_then(|dir| dir.parent()) {
                    let app = version.join("Resources/Python.app/Contents/MacOS/Python");
                    if is_real_file(&app).unwrap_or(false) {
                        push_unique(&mut role.executables, app);
                    }
                }
                push_unique(&mut role.executables, real);
            }
        }
        if forwarded.symlink_metadata().is_ok() {
            push_unique(&mut role.executables, forwarded);
        }
    }
    // Linux python3 is a symlink to python3.X. The matching lib directory is
    // the standard library. No process is started to discover it.
    let Ok(target) = std::fs::read_link(python) else {
        return;
    };
    let Some(name) = target.file_name() else {
        return;
    };
    for root in ["/usr/lib", "/usr/lib64"] {
        let dir = Path::new(root).join(name);
        if !python_runtime_dir(&dir) {
            continue;
        }
        push_path_ancestors(&mut role.metadata_literals, &dir);
        push_unique(&mut role.read_dirs, dir);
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
fn python_runtime_dir(dir: &Path) -> bool {
    if !dir.is_absolute() || blocked_scratch(dir) || covers_user_home(dir) || under_user_home(dir) {
        return false;
    }
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return false;
    }
    let text = dir.to_string_lossy();
    text.contains("Python3.framework") || text.contains("/lib/python")
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn helper_binary(name: &str) -> Option<PathBuf> {
    for dir in ["/bin", "/usr/bin"] {
        let path = Path::new(dir).join(name);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn mentions_command(body: &str, command: &str) -> bool {
    let bytes = body.as_bytes();
    let needle = command.as_bytes();
    let mut start = 0;
    while let Some(offset) = body[start..].find(command) {
        let at = start + offset;
        let before = at == 0 || !is_word_byte(bytes[at - 1]);
        let after_at = at + needle.len();
        let after = after_at == bytes.len() || !is_word_byte(bytes[after_at]);
        let boundary = at == 0
            || matches!(
                bytes[at - 1],
                b' ' | b'\n' | b'\t' | b'\r' | b';' | b'|' | b'&' | b'(' | b'`' | b'\'' | b'"'
            );
        if before && after && boundary {
            return true;
        }
        start = at + needle.len();
    }
    false
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn absolute_paths(text: &str) -> Vec<PathBuf> {
    let bytes = text.as_bytes();
    let mut paths = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'/' && (index == 0 || !is_word_byte(bytes[index - 1])) {
            let start = index;
            index += 1;
            while index < bytes.len() && is_path_byte(bytes[index]) {
                index += 1;
            }
            if let Ok(path) = std::str::from_utf8(&bytes[start..index]) {
                if path.len() > 1 {
                    paths.push(PathBuf::from(path));
                }
            }
        } else {
            index += 1;
        }
    }
    paths
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn is_path_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-' | b'+')
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn grant_script_path(role: &mut Role, path: &Path) {
    if path.components().any(|component| {
        matches!(
            component,
            std::path::Component::ParentDir | std::path::Component::CurDir
        )
    }) {
        // The script opens the path it wrote. Seatbelt matches the resolved
        // inode, so a `..` path grants only that inode, not the `..` text.
        if let Ok(real) = std::fs::canonicalize(path) {
            if real.as_path() != path {
                grant_script_path(role, &real);
            }
        }
        return;
    }
    if let Some(parent) = path.parent() {
        // Ubuntu ships python3 as a link to the versioned interpreter.
        // Grant that one executable, never its containing directory.
        #[cfg(target_os = "linux")]
        if path == Path::new("/usr/bin/python3") || path == Path::new("/bin/python3") {
            if let Ok(real) = resolved_executable(path) {
                if real.parent() == Some(Path::new("/usr/bin")) && file_is_executable(&real) {
                    push_unique(&mut role.executables, real);
                    grant_python_runtime(role, path);
                    return;
                }
            }
        }
        if (parent == Path::new("/bin") || parent == Path::new("/usr/bin"))
            && is_real_file(path).unwrap_or(false)
        {
            push_unique(&mut role.executables, path.to_path_buf());
            if path.file_name() == Some(std::ffi::OsStr::new("python3")) {
                grant_python_runtime(role, path);
            }
            return;
        }
    }
    if is_real_file(path).unwrap_or(false) {
        // A named file is executable only when it is already executable.
        // Reading every path in the script would hand the script the Home.
        if file_is_executable(path) && executable_ok(path, role) {
            push_unique(&mut role.executables, path.to_path_buf());
        } else if let Some(parent) = path.parent() {
            grant_script_directory(role, parent);
        }
        return;
    }
    if owned_dir(path) {
        grant_script_directory(role, path);
        return;
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            grant_script_directory(role, parent);
        }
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
fn grant_script_directory(role: &mut Role, dir: &Path) {
    grant_one_directory(role, dir);
    if let Ok(real) = std::fs::canonicalize(dir) {
        if real.as_path() != dir {
            grant_one_directory(role, &real);
        }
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
fn grant_one_directory(role: &mut Role, dir: &Path) {
    // A macOS tempfile directory is 0755 after the process umask. Owner write
    // with no group or other write is the scratch grant. Materialize does not
    // chmod existing_writes, so the directory mode stays as the fixture set it.
    let scratch = private_owner_write(dir)
        && scratch_ok(dir, role)
        && (owner_only_mode(dir) || in_user_temp(dir));
    let granted = if scratch {
        push_unique(&mut role.existing_writes, dir.to_path_buf());
        // A fixture writes a helper and execs it. The scratch is the only
        // tree that gains process-exec; listed binaries stay the rest.
        push_unique(&mut role.executable_trees, dir.to_path_buf());
        true
    } else if read_ok(dir, role) {
        push_unique(&mut role.read_dirs, dir.to_path_buf());
        true
    } else {
        false
    };
    if granted {
        push_path_ancestors(&mut role.metadata_literals, dir);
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
fn file_is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    use std::os::unix::fs::MetadataExt;
    meta.is_file() && !meta.file_type().is_symlink() && meta.mode() & 0o111 != 0
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn executable_ok(path: &Path, role: &Role) -> bool {
    if near_home_secret(path) {
        return false;
    }
    if role.deny_trees.iter().any(|tree| path.starts_with(tree))
        || role.denies.iter().any(|deny| path == deny)
    {
        return false;
    }
    if let Some(home) = home_anchor(role) {
        if path.starts_with(home) {
            return false;
        }
    }
    true
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn home_anchor(role: &Role) -> Option<&Path> {
    role.denies.iter().find_map(|deny| {
        let identity = deny.parent()?;
        if identity.file_name() == Some(std::ffi::OsStr::new("identity"))
            && deny.file_name() == Some(std::ffi::OsStr::new("device.key"))
        {
            identity.parent()
        } else {
            None
        }
    })
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn scratch_ok(dir: &Path, role: &Role) -> bool {
    read_ok(dir, role) && !is_source_tree(dir) && !under_user_home(dir)
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn read_ok(dir: &Path, role: &Role) -> bool {
    if !owned_dir(dir) || blocked_scratch(dir) || covers_user_home(dir) {
        return false;
    }
    // A directory inside the user home is readable only when it is a source
    // tree the script named. Writable scratch stays outside that home.
    if under_user_home(dir) && !is_source_tree(dir) {
        return false;
    }
    if near_home_secret(dir)
        || dir.join("identity").join("device.key").exists()
        || dir.join("runtime-coords.json").exists()
        || dir.join("ElastOS/SystemServices/Wallet").exists()
    {
        return false;
    }
    if let Some(home) = home_anchor(role) {
        if home.starts_with(dir) {
            return false;
        }
    }
    let covers = |path: &Path| path != dir && path.starts_with(dir);
    !role.denies.iter().any(|path| covers(path))
        && !role.deny_trees.iter().any(|path| covers(path))
        && !role.existing_writes.iter().any(|path| covers(path))
        && !role.writable_dirs.iter().any(|path| covers(path))
        && !role.read_dirs.iter().any(|path| covers(path))
        && !role.required_read_dirs.iter().any(|path| covers(path))
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn blocked_scratch(dir: &Path) -> bool {
    const BLOCKED: &[&str] = &[
        "/",
        "/bin",
        "/sbin",
        "/usr",
        "/usr/bin",
        "/usr/sbin",
        "/usr/lib",
        "/usr/lib64",
        "/lib",
        "/lib64",
        "/etc",
        "/tmp",
        "/private",
        "/private/tmp",
        "/var",
        "/var/tmp",
        "/private/var",
        "/private/var/tmp",
        "/proc",
        "/dev",
        "/System",
        "/Users",
        "/home",
        "/opt",
        "/Applications",
        "/Library",
    ];
    BLOCKED.iter().any(|blocked| dir == Path::new(blocked))
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn under_user_home(dir: &Path) -> bool {
    let Ok(home) = std::env::var("HOME") else {
        return false;
    };
    dir.starts_with(PathBuf::from(home))
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn covers_user_home(dir: &Path) -> bool {
    let Ok(home) = std::env::var("HOME") else {
        return false;
    };
    let home = PathBuf::from(home);
    dir == home || home.starts_with(dir)
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn is_source_tree(dir: &Path) -> bool {
    let mut current = Some(dir);
    while let Some(dir) = current {
        if dir.join("Cargo.toml").is_file() || dir.join(".git").exists() {
            return true;
        }
        if dir == Path::new("/") {
            break;
        }
        current = dir.parent();
    }
    false
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn owned_dir(dir: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return false;
    }
    use std::os::unix::fs::MetadataExt;
    meta.uid() == unsafe { libc::geteuid() }
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn owner_only_mode(dir: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    use std::os::unix::fs::MetadataExt;
    meta.is_dir() && !meta.file_type().is_symlink() && meta.mode() & 0o777 == 0o700
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn in_user_temp(dir: &Path) -> bool {
    let temp = std::env::temp_dir();
    let mut roots = vec![temp.clone()];
    if let Ok(real) = std::fs::canonicalize(&temp) {
        if real != temp {
            roots.push(real);
        }
    }
    let mut candidates = vec![dir.to_path_buf()];
    if let Ok(real) = std::fs::canonicalize(dir) {
        if real.as_path() != dir {
            candidates.push(real);
        }
    }
    candidates
        .iter()
        .any(|dir| roots.iter().any(|root| dir.starts_with(root)))
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn private_owner_write(dir: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    use std::os::unix::fs::MetadataExt;
    let mode = meta.mode() & 0o777;
    meta.is_dir() && !meta.file_type().is_symlink() && mode & 0o200 != 0 && mode & 0o022 == 0
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn push_unique<T: PartialEq>(items: &mut Vec<T>, item: T) {
    if !items.contains(&item) {
        items.push(item);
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

fn accept_socket_shape(path: &Path) -> Result<(), &'static str> {
    plain_absolute(path)?;
    reject_symlink(path)?;
    let parent = path.parent().ok_or(CONFINEMENT_REFUSAL)?;
    if parent.as_os_str().is_empty() || path.file_name().is_none() {
        return Err(CONFINEMENT_REFUSAL);
    }
    if parent.exists() && !dir_or_dir_link(parent)? {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(())
}

/// Resolve ancestor symlinks once and refuse a socket whose directory is the
/// temp root. The profile then names the private directory, not `/tmp`.
fn accept_socket(path: &Path) -> Result<PathBuf, &'static str> {
    accept_socket_shape(path)?;
    let parent = path.parent().ok_or(CONFINEMENT_REFUSAL)?;
    let name = path.file_name().ok_or(CONFINEMENT_REFUSAL)?;
    let parent = resolve_root_once(parent)?;
    if is_temp_root(&parent) {
        return Err(CONFINEMENT_REFUSAL);
    }
    #[cfg(any(
        test,
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    if parent.exists() {
        require_private_socket_parent(&parent)?;
    }
    Ok(parent.join(name))
}

fn canonical_home(home: &Path) -> Result<PathBuf, &'static str> {
    if home
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return Err(CONFINEMENT_REFUSAL);
    }
    let home = if home.exists() {
        home.canonicalize().map_err(|_| CONFINEMENT_REFUSAL)?
    } else {
        home.to_path_buf()
    };
    accept_directory(&home)?;
    Ok(home)
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn push_home_denies(role: &mut Role, home: &Path) {
    role.denies.push(home.join("identity").join("device.key"));
    role.deny_trees
        .extend(HOME_SECRETS.iter().map(|secret| home.join(secret)));
}

/// The Home folders no helper may reach, as named and as resolved.
const HOME_SECRETS: [&str; 5] = [
    "identity",
    "ElastOS/SystemServices/Wallet",
    "ElastOS/System/Auth",
    "providers",
    "did",
];

/// What else of a Home the Browser's machine has no use for: files of people, agents and
/// apps, stores, keys, rights and Homes. Each new folder with any of these goes in here.
const HOME_PRIVATE: &str = "Users UsersAI AppCapsules Local ElastOS managed-runtimes \
    publisher shares collaboration protected-content enclaves backups recovery-kit-transfer \
    other-services app-files app-pass-sales inspect-actions storage capability_store \
    ipfs-repo ipfs-in ipfs-out ipfs-public model-preparation signing_key ca.key tls.key";

/// Whether these are there tells Home something, so no start may make one of them.
const HOME_MAKES: &str = "AppCapsules storage capability_store collaboration model-preparation \
    signing_key ca.key tls.key";

/// The Home that runs `home` as one of its own, if there is one.
fn outer_home(home: &Path) -> Option<&Path> {
    home.ancestors()
        .find(|folder| folder.ends_with("managed-runtimes"))?
        .parent()
}

/// Whether `path` is, holds or lies in a secret of the Home around it, for a
/// role that was not told which Home that is.
#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn near_home_secret(path: &Path) -> bool {
    let Ok(real) = path.canonicalize() else {
        return true;
    };
    real.ancestors()
        .filter(|home| home.join("identity").join("device.key").exists())
        .any(|home| refuse_home_secret(home, &real).is_err())
}

/// Linux cannot take a child back out of an allowed directory, so a grant
/// that contains a secret is refused on every system.
fn refuse_home_secret(home: &Path, path: &Path) -> Result<(), &'static str> {
    use std::os::unix::fs::MetadataExt;
    for secret in HOME_SECRETS {
        let named = home.join(secret);
        let real = match named.canonicalize() {
            Ok(real) => real,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => named.clone(),
            Err(_) => return Err(CONFINEMENT_REFUSAL),
        };
        for secret in [&named, &real] {
            if path.starts_with(secret) || secret.starts_with(path) {
                return Err(CONFINEMENT_REFUSAL);
            }
        }
    }
    let metadata = path.metadata().map_err(|_| CONFINEMENT_REFUSAL)?;
    if metadata.is_file() && metadata.nlink() > 1 && path.starts_with(home) {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(())
}

#[cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
impl VmHostPlan {
    fn command(&self, executable: &Path) -> Result<Command, &'static str> {
        for root in &self.roots {
            ensure_private_dir(root)?;
        }
        for dir in parent_dirs(&self.sockets)? {
            prepare_socket_dir(&dir)?;
        }
        let mut hidden = Vec::new();
        let used = |place: &PathBuf| cfg!(target_os = "macos") || place.exists();
        for home in [Some(self.home.as_path()), outer_home(&self.home)]
            .into_iter()
            .flatten()
        {
            hidden.extend(HOME_SECRETS.map(|name| home.join(name)));
            for name in HOME_PRIVATE.split_ascii_whitespace() {
                let place = home.join(name);
                // Linux covers only what is there, so the start makes it. A Mac names it anyway.
                if !HOME_MAKES.split_ascii_whitespace().any(|own| own == name) || used(&place) {
                    hidden.push(place);
                }
            }
            hidden.extend(crate::key_beside(home).filter(used));
        }
        // A Home that itself runs in such a folder keeps what it starts there.
        hidden.retain(|folder| !self.home.starts_with(folder));
        let mut secrets = Vec::new();
        for named in hidden {
            match named.canonicalize() {
                Ok(real) => push_unique(&mut secrets, real),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(CONFINEMENT_REFUSAL),
            }
            push_unique(&mut secrets, named);
        }
        #[cfg(target_os = "linux")]
        let command = linux::build_vm_host(executable, &secrets, &self.home);
        #[cfg(target_os = "macos")]
        let command = macos::build_vm_host(executable, &secrets, &self.home);
        command
    }
}

/// Move a legacy coord file into `ipfs-coord/` before either provider is
/// confined. Later renames stay inside that directory.
fn migrate_private_coord(home: &Path) -> Result<(), &'static str> {
    let old = home.join("ipfs-coords.json");
    reject_symlink(&old)?;
    let dir = home.join("ipfs-coord");
    reject_symlink(&dir)?;
    let new = dir.join("coords.json");
    if old.is_file() && !new.exists() {
        std::fs::create_dir_all(&dir).map_err(|_| CONFINEMENT_REFUSAL)?;
        std::fs::rename(&old, &new).map_err(|_| CONFINEMENT_REFUSAL)?;
    }
    Ok(())
}

fn is_temp_root(path: &Path) -> bool {
    matches!(
        path.to_str(),
        Some("/tmp" | "/private/tmp" | "/var/tmp" | "/private/var/tmp")
    )
}

fn path_names(path: &Path) -> Result<Vec<std::ffi::OsString>, &'static str> {
    let mut names = Vec::new();
    for component in path.components() {
        match component {
            std::path::Component::RootDir => {}
            std::path::Component::Normal(name) => names.push(name.to_os_string()),
            _ => return Err(CONFINEMENT_REFUSAL),
        }
    }
    if names.is_empty() {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(names)
}

/// Resolve one leading symlink chain (the `/tmp` -> `/private/tmp` case).
/// After the first real directory, a symlink component is below that
/// directory and is refused. The final component must not be a symlink.
fn resolve_root_once(path: &Path) -> Result<PathBuf, &'static str> {
    plain_absolute(path)?;
    let names = path_names(path)?;
    let mut real = PathBuf::from("/");
    let mut index = 0;
    let mut seen_real_dir = false;
    while index < names.len() {
        let candidate = real.join(&names[index]);
        match std::fs::symlink_metadata(&candidate) {
            Ok(meta) if meta.file_type().is_symlink() => {
                if seen_real_dir || index + 1 == names.len() {
                    return Err(CONFINEMENT_REFUSAL);
                }
                let target = candidate.canonicalize().map_err(|_| CONFINEMENT_REFUSAL)?;
                if !is_real_dir(&target)? {
                    return Err(CONFINEMENT_REFUSAL);
                }
                real = target;
                seen_real_dir = true;
                index += 1;
            }
            Ok(meta) if meta.is_dir() => {
                real = candidate;
                seen_real_dir = true;
                index += 1;
            }
            Ok(_) => return Err(CONFINEMENT_REFUSAL),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                for pending in &names[index..] {
                    real.push(pending);
                }
                return Ok(real);
            }
            Err(_) => return Err(CONFINEMENT_REFUSAL),
        }
    }
    Ok(real)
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
    resolve_cloudflared_from(provider, configured, nonempty_env)
}

fn resolve_cloudflared_from(
    provider: &Path,
    configured: Option<&Path>,
    env: impl Fn(&str) -> Option<String>,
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
    if let Some(data) = env("ELASTOS_DATA_DIR") {
        candidates.push(PathBuf::from(data).join("bin/cloudflared"));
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

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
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

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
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

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(super) fn materialize(role: &Role) -> Result<(), &'static str> {
    for dir in &role.private_dirs {
        ensure_private_dir(dir)?;
    }
    for dir in &role.writable_dirs {
        ensure_private_dir(dir)?;
    }
    for dir in &role.unlisted_dirs {
        ensure_private_dir(dir)?;
    }
    for dir in &role.socket_dirs {
        prepare_socket_dir(dir)?;
    }
    for dir in &role.executable_trees {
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

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn open_root_dir() -> Result<std::fs::File, &'static str> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open("/")
        .map_err(|_| CONFINEMENT_REFUSAL)
}

/// Walk every component with `O_NOFOLLOW`. Missing components are created
/// only when `create` is set. A symlink anywhere on the walk is refused.
#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn open_dir_nofollow(path: &Path, create: bool) -> Result<std::fs::File, &'static str> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    let names = path_names(path)?;
    let mut current = open_root_dir()?;
    const FLAGS: libc::c_int =
        libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_RDONLY;
    for name in &names {
        let c_name = std::ffi::CString::new(name.as_bytes()).map_err(|_| CONFINEMENT_REFUSAL)?;
        let fd = unsafe { libc::openat(current.as_raw_fd(), c_name.as_ptr(), FLAGS) };
        if fd >= 0 {
            current = unsafe { std::fs::File::from_raw_fd(fd) };
            continue;
        }
        let error = std::io::Error::last_os_error();
        let missing = error.kind() == std::io::ErrorKind::NotFound;
        if !create || !missing {
            return Err(CONFINEMENT_REFUSAL);
        }
        if unsafe { libc::mkdirat(current.as_raw_fd(), c_name.as_ptr(), 0o700) } < 0 {
            let again = std::io::Error::last_os_error();
            if again.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(CONFINEMENT_REFUSAL);
            }
        }
        let fd = unsafe { libc::openat(current.as_raw_fd(), c_name.as_ptr(), FLAGS) };
        if fd < 0 {
            return Err(CONFINEMENT_REFUSAL);
        }
        current = unsafe { std::fs::File::from_raw_fd(fd) };
    }
    Ok(current)
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn ensure_private_dir(dir: &Path) -> Result<(), &'static str> {
    let directory = open_dir_nofollow(dir, true)?;
    tighten(&directory, 0o700)
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn prepare_socket_dir(dir: &Path) -> Result<(), &'static str> {
    if !dir.exists() {
        ensure_private_dir(dir)?;
    }
    require_private_socket_parent(dir)
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn require_private_socket_parent(dir: &Path) -> Result<(), &'static str> {
    let directory = open_dir_nofollow(dir, false)?;
    require_owner_mode(&directory, 0o700)
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn require_owner_mode(file: &std::fs::File, mode: u32) -> Result<(), &'static str> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata().map_err(|_| CONFINEMENT_REFUSAL)?;
    if metadata.uid() != unsafe { libc::geteuid() } {
        return Err(CONFINEMENT_REFUSAL);
    }
    if metadata.mode() & 0o777 != mode {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(())
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn ensure_private_file(path: &Path) -> Result<(), &'static str> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    let name = path.file_name().ok_or(CONFINEMENT_REFUSAL)?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or(CONFINEMENT_REFUSAL)?;
    let c_name = std::ffi::CString::new(name.as_bytes()).map_err(|_| CONFINEMENT_REFUSAL)?;
    const FLAGS: libc::c_int = libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let parent_file = open_dir_nofollow(parent, false)?;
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

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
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

/// Numbers for calls whose libc constant is missing on some Linux targets.
/// aarch64 glibc has no `SYS_dup2`, `SYS_vfork`, or `SYS_epoll_wait`, and
/// no `SYS_renameat` (the kernel number is 38). `None` means the call is
/// not installed.
#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(super) fn linux_syscall_number(name: &str, arch: &str) -> Option<i64> {
    match (name, arch) {
        ("dup2", "x86_64") => Some(33),
        ("vfork", "x86_64") => Some(58),
        ("epoll_wait", "x86_64") => Some(232),
        ("renameat", "x86_64") => Some(264),
        ("renameat", "aarch64") => Some(38),
        _ => None,
    }
}

#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
const LINUX_AF_INET: u16 = 2;
#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
const LINUX_AF_INET6: u16 = 10;
#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(super) const LOOPBACK_CONTINUE: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(super) enum LoopbackAction {
    ContinueConnected,
    Emulate,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(super) struct LoopbackReply {
    pub error: i32,
    pub val: i64,
    pub flags: u32,
}

/// The syscall numbers are the caller's. Only `sendto` with a null address
/// and a zero length is continued: those registers are the whole request.
/// `connect`, `bind`, and `sendmsg` always emulate, because the address or
/// the header lives in provider memory.
#[derive(Debug, Clone, Copy)]
#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(super) struct LoopbackCall {
    pub number: i64,
    pub connect: i64,
    pub bind: i64,
    pub sendto: i64,
    pub sendmsg: i64,
    pub address: u64,
    pub length: u64,
}

#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(super) fn loopback_notification_action(call: LoopbackCall) -> LoopbackAction {
    if call.number == call.sendto {
        return loopback_sendto_action(call.address, call.length);
    }
    if call.number == call.connect || call.number == call.bind || call.number == call.sendmsg {
        return LoopbackAction::Emulate;
    }
    LoopbackAction::Deny
}

#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(super) fn loopback_sendto_action(address: u64, length: u64) -> LoopbackAction {
    if address == 0 && length == 0 {
        LoopbackAction::ContinueConnected
    } else if address == 0 || !(2..=128).contains(&length) {
        LoopbackAction::Deny
    } else {
        LoopbackAction::Emulate
    }
}

#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(super) fn loopback_reply(action: LoopbackAction, result: i64) -> LoopbackReply {
    match action {
        LoopbackAction::Deny => LoopbackReply {
            error: -libc::EACCES,
            val: 0,
            flags: 0,
        },
        LoopbackAction::ContinueConnected => LoopbackReply {
            error: 0,
            val: 0,
            flags: LOOPBACK_CONTINUE,
        },
        LoopbackAction::Emulate => {
            if result < 0 {
                LoopbackReply {
                    error: result as i32,
                    val: 0,
                    flags: 0,
                }
            } else {
                LoopbackReply {
                    error: 0,
                    val: result,
                    flags: 0,
                }
            }
        }
    }
}

/// Linux `sockaddr` layout. The first address octet of IPv4 is byte 4.
/// IPv6 `::1` is bytes 8 through 23. These numbers are Linux's, not the
/// host libc's.
#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(super) fn sockaddr_bytes_are_loopback(bytes: &[u8]) -> bool {
    if bytes.len() < 2 {
        return false;
    }
    let family = u16::from_ne_bytes([bytes[0], bytes[1]]);
    if family == LINUX_AF_INET {
        return bytes.len() >= 8 && bytes[4] == 127;
    }
    family == LINUX_AF_INET6
        && bytes.len() >= 24
        && bytes[8..24] == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]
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

    /// The boxed command, while no other test can force a refusal.
    fn planned(plan: FencePlan, program: &Path) -> Result<Command, &'static str> {
        let _available = crate::test_hooks::keep_confinement_available();
        plan.command(program)
    }

    /// Run one system tool as the boxed program.
    fn boxed(plan: FencePlan, tool: &str, args: &[&Path]) -> std::process::Output {
        let tool = helper_binary(tool).unwrap().canonicalize().unwrap();
        planned(plan, &tool).unwrap().args(args).output().unwrap()
    }

    fn home_with_key() -> (TestHome, PathBuf) {
        let home = TestHome::new();
        let key = home.0.join("identity/device.key");
        std::fs::create_dir_all(key.parent().unwrap()).unwrap();
        std::fs::write(&key, b"private").unwrap();
        std::fs::create_dir(home.0.join("config")).unwrap();
        std::fs::write(home.0.join("config/a.json"), b"public").unwrap();
        std::fs::create_dir(home.0.join("staged")).unwrap();
        (home, key)
    }

    #[test]
    fn a_helper_uses_its_grants_and_nothing_else_in_the_home() {
        let (home, key) = home_with_key();
        std::fs::write(home.0.join("other.json"), b"other").unwrap();
        let plan = || {
            FencePlan::helper(
                Some(&home.0),
                HelperGrants {
                    reads: vec![home.0.join("config"), home.0.join("missing")],
                    write_dirs: vec![home.0.join("staged")],
                    ..HelperGrants::default()
                },
            )
            .unwrap()
        };
        let read = boxed(plan(), "cat", &[&home.0.join("config/a.json")]);
        assert_eq!(read.stdout, b"public", "{read:?}");
        for closed in [&key, &home.0.join("other.json")] {
            let read = boxed(plan(), "cat", &[closed]);
            assert!(!read.status.success(), "{} opened", closed.display());
            assert!(read.stdout.is_empty());
        }
        let copied = home.0.join("staged/a.json");
        let copy = boxed(plan(), "cp", &[&home.0.join("config/a.json"), &copied]);
        assert!(copy.status.success(), "{copy:?}");
        let refused = home.0.join("config/b.json");
        let copy = boxed(plan(), "cp", &[&copied, &refused]);
        assert!(!copy.status.success());
        assert!(!refused.exists());
    }

    /// Stopping Home in its terminal stops its helpers too. Each goes on with the
    /// wait it was in. Refused, that wait would end the helper with an error.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_helper_that_was_stopped_goes_on_with_its_wait() {
        let sleep = helper_binary("sleep").unwrap().canonicalize().unwrap();
        let mut command = planned(FencePlan::StdioOnly, &sleep).unwrap();
        let mut child = command.arg("2").spawn().unwrap();
        let pid = child.id();
        let until = |what: &str, holds: &dyn Fn() -> bool| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !holds() {
                assert!(std::time::Instant::now() < end, "{what}");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let read = |name: &str| std::fs::read_to_string(format!("/proc/{pid}/{name}")).unwrap();
        let waits = [libc::SYS_clock_nanosleep, libc::SYS_nanosleep].map(|call| call.to_string());
        until("it does not wait", &|| {
            waits
                .iter()
                .any(|call| read("syscall").split(' ').next() == Some(call))
        });
        let signal = |signal| assert_eq!(unsafe { libc::kill(pid as i32, signal) }, 0);
        signal(libc::SIGSTOP);
        until("it does not stop", &|| read("status").contains("State:\tT"));
        signal(libc::SIGCONT);
        assert!(child.wait().unwrap().success());
    }

    /// A person's Home may lie behind a link, as every temporary folder on
    /// macOS does. The program is told the path as the person wrote it.
    #[test]
    fn a_helper_opens_its_grants_through_a_link_above_the_home() {
        let (home, key) = home_with_key();
        let above = home.0.join("above");
        std::os::unix::fs::symlink(home.0.parent().unwrap(), &above).unwrap();
        let link = above.join(home.0.file_name().unwrap());
        let plan = || {
            FencePlan::helper(
                Some(&link),
                HelperGrants {
                    reads: vec![link.join("config")],
                    write_dirs: vec![link.join("staged")],
                    ..HelperGrants::default()
                },
            )
            .unwrap()
        };
        let read = boxed(plan(), "cat", &[&link.join("config/a.json")]);
        assert_eq!(read.stdout, b"public", "{read:?}");
        let copied = link.join("staged/a.json");
        let copy = boxed(plan(), "cp", &[&link.join("config/a.json"), &copied]);
        assert!(copy.status.success(), "{copy:?}");
        for closed in [link.join("identity/device.key"), key] {
            let read = boxed(plan(), "cat", &[&closed]);
            assert!(!read.status.success() && read.stdout.is_empty(), "{read:?}");
        }
    }

    #[test]
    fn a_helper_grant_that_reaches_a_home_secret_is_refused() {
        let (home, key) = home_with_key();
        std::fs::hard_link(&key, home.0.join("config/linked")).unwrap();
        std::os::unix::fs::symlink(home.0.join("identity"), home.0.join("alias")).unwrap();
        let refused = |grants| {
            assert_eq!(
                FencePlan::helper(Some(&home.0), grants).err(),
                Some(CONFINEMENT_REFUSAL)
            );
        };
        for path in [
            home.0.clone(),
            home.0.join("identity"),
            home.0.join("alias"),
            home.0.join("config/linked"),
            key.clone(),
            PathBuf::from("relative"),
        ] {
            refused(HelperGrants {
                reads: vec![path.clone()],
                ..HelperGrants::default()
            });
            refused(HelperGrants {
                write_dirs: vec![path],
                ..HelperGrants::default()
            });
        }
        refused(HelperGrants {
            write_dirs: vec![home.0.join("absent")],
            ..HelperGrants::default()
        });
    }

    #[test]
    fn the_vm_host_works_beside_the_home_secrets_and_cannot_move_them() {
        let (home, key) = home_with_key();
        let plan = || FencePlan::vm_host(&home.0, Vec::new(), Vec::new()).unwrap();
        std::fs::create_dir(home.0.join("browser-vm")).unwrap();
        let read = boxed(plan(), "cat", &[&home.0.join("config/a.json")]);
        assert_eq!(read.stdout, b"public", "{read:?}");
        let image = home.0.join("browser-vm/image");
        let copy = boxed(plan(), "cp", &[&home.0.join("config/a.json"), &image]);
        assert!(copy.status.success(), "{copy:?}");
        let read = boxed(plan(), "cat", &[&key]);
        assert!(!read.status.success() && read.stdout.is_empty(), "{read:?}");
        let outside = home.0.join("browser-vm/linked");
        for (tool, from, to) in [
            ("ln", key.clone(), outside.clone()),
            ("cp", key.clone(), outside.clone()),
            ("mv", home.0.join("identity"), home.0.join("moved")),
        ] {
            let done = boxed(plan(), tool, &[&from, &to]);
            assert!(!done.status.success(), "{tool} {} worked", from.display());
            assert!(!to.exists() && key.exists());
        }
        // Moving a folder above the secret must not open it under a new name.
        let moved = home.0.with_extension("moved");
        let script = format!(
            "mv '{home}' '{moved}'; cat '{home}/identity/device.key' '{moved}/identity/device.key'",
            home = home.0.display(),
            moved = moved.display()
        );
        let read = planned(plan(), Path::new("/bin/sh"))
            .unwrap()
            .args(["-c", &script])
            .output()
            .unwrap();
        if moved.exists() {
            std::fs::rename(&moved, &home.0).unwrap();
        }
        assert!(read.stdout.is_empty(), "{read:?}");
        assert_eq!(std::fs::read(&key).unwrap(), b"private");
    }

    /// Home holds the check of a box's addresses while the box runs. A program
    /// that Home starts beside it finds neither that nor another handle of a box.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_beside_a_box_finds_no_handle_of_it() {
        // In a process of its own: only then the handles counted here are its own.
        let name = "stdio::tests::a_program_beside_a_box_finds_no_handle_of_it";
        if std::env::var_os("ELASTOS_TEST_ALONE").is_none() {
            let mut alone = Command::new(std::env::current_exe().unwrap());
            let alone = alone.args(["--exact", name, "--nocapture"]);
            let done = alone.env("ELASTOS_TEST_ALONE", "1").output().unwrap();
            let said = String::from_utf8_lossy(&done.stdout);
            assert!(said.contains("1 passed"), "{said} {done:?}");
            return;
        }
        let targets = |list: std::process::Output| -> Vec<String> {
            let list = String::from_utf8(list.stdout).unwrap();
            let targets = list.lines().filter_map(|line| line.split_once(" -> "));
            let mut targets: Vec<_> = targets.map(|(_, target)| target.to_owned()).collect();
            targets.retain(|name| name.starts_with("anon_inode:") || name.starts_with("socket:"));
            targets
        };
        let beside = || {
            let mut list = Command::new("/bin/ls");
            targets(list.args(["-l", "/proc/self/fd"]).output().unwrap())
        };
        // Sockets and checks that this process itself has open.
        let targets_of_home = || {
            let open = std::fs::read_dir("/proc/self/fd").unwrap();
            open.filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
                .filter(|target| target.to_string_lossy().contains(':'))
                .count()
        };
        let threads = || std::fs::read_dir("/proc/self/task").unwrap().count();
        let before_all = (threads(), targets_of_home());
        let before = beside();
        let (home, _) = home_with_key();
        let site = home.0.join("site");
        std::fs::create_dir(&site).unwrap();
        let socket = home.0.join("ipc/control.sock");
        let waits = helper_binary("cat").unwrap().canonicalize().unwrap();
        let mut boxes = [
            FencePlan::site(site),
            FencePlan::browser_engine(Vec::new(), vec![socket], Vec::new()),
            FencePlan::vm_host(&home.0, Vec::new(), Vec::new()),
            FencePlan::ipfs(home.0.clone()),
        ]
        .map(|plan| {
            let mut command = planned(plan.unwrap(), &waits).unwrap();
            command.stdin(std::process::Stdio::piped()).spawn().unwrap()
        });
        // The site and the storage helper have such a check, each with its own thread in Home.
        let held = || {
            let open = std::fs::read_dir("/proc/self/fd").unwrap();
            open.filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
                .filter(|target| target == Path::new("anon_inode:seccomp notify"))
                .count()
        };
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while held() < 2 {
            assert!(std::time::Instant::now() < limit, "Home holds no check");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let found = beside();
        for running in &mut boxes {
            assert!(running.try_wait().unwrap().is_none(), "a box ended early");
            running.kill().unwrap();
            running.wait().unwrap();
        }
        assert_eq!(found, before);
        // With the box its check ends: Home has its handles and its thread back.
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let left = || (held(), threads(), targets_of_home());
        while left() != (0, before_all.0, before_all.1) {
            let now = std::time::Instant::now();
            assert!(now < limit, "left behind: {:?}, {before_all:?}", left());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// The storage helper opens its own socket on the number that handed the
    /// supervisor over, and tries to send past the address check.
    #[cfg(target_os = "linux")]
    #[test]
    fn private_storage_cannot_send_past_the_address_check() {
        let (home, _) = home_with_key();
        let source = home.0.join("send.c");
        let text = r#"
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <sys/prctl.h>
#include <sys/socket.h>
#ifndef MSG_FASTOPEN
#define MSG_FASTOPEN 0x20000000
#endif
int main(void) {
    for (int number = 3; number <= 1023; number += 1020) {
        int made = socket(AF_INET, SOCK_STREAM, 0);
        int fd = made == number ? made : fcntl(made, F_DUPFD_CLOEXEC, number);
        struct sockaddr_in to = {.sin_family = AF_INET, .sin_port = htons(9)};
        inet_pton(AF_INET, "192.0.2.1", &to.sin_addr);
        struct iovec part = {"x", 1};
        struct msghdr message = {.msg_name = &to, .msg_namelen = sizeof to, .msg_iov = &part, .msg_iovlen = 1};
        errno = 0;
        long sent = sendmsg(fd, &message, MSG_FASTOPEN | MSG_DONTWAIT | MSG_NOSIGNAL);
        printf("%d %ld %d\n", fd, sent, errno);
    }
    errno = 0;
    int filter = prctl(PR_SET_SECCOMP, 2, 0);
    printf("filter %d %d\n", filter, errno);
}
"#;
        std::fs::write(&source, text).unwrap();
        let program = home.0.join("send");
        let built = Command::new("cc")
            .arg("-o")
            .args([&program, &source])
            .status()
            .unwrap();
        assert!(built.success());
        let plan = FencePlan::ipfs(home.0.clone()).unwrap();
        let output = planned(plan, &program).unwrap().output().unwrap();
        let refused = libc::EACCES;
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!("3 -1 {refused}\n1023 -1 {refused}\nfilter -1 {refused}\n"),
            "{output:?}"
        );
    }

    /// A helper reads its own limits. It neither reads nor changes those of
    /// another process, also when the address of the new limit holds the number
    /// of a call that it may make. The kernel's own refusal would be EPERM.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_helper_reaches_no_limits_of_other_processes() {
        let (home, _) = home_with_key();
        let source = home.0.join("limits.c");
        let text = r#"
#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <unistd.h>
static void ask(const char *name, long pid, void *new, void *old) {
    errno = 0;
    long done = syscall(SYS_prlimit64, pid, RLIMIT_FSIZE, new, old);
    printf("%s %ld %d\n", name, done, errno);
}
int main(int count, char **names) {
    struct rlimit64 old;
    ask("own", 0, NULL, &old);
    ask("other", atol(names[count - 1]), NULL, &old);
    ask("change", 0, &old, NULL);
    void *place = (void *)((unsigned long)SYS_socket << 32);
    struct rlimit64 *new = mmap(place, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
    if (new != place) return 1;
    *new = old;
    ask("crafted", 2, new, NULL); // 2 is AF_INET as well
}
"#;
        std::fs::write(&source, text).unwrap();
        let program = home.0.join("limits");
        let built = Command::new("cc")
            .arg("-o")
            .args([&program, &source])
            .status()
            .unwrap();
        assert!(built.success());
        let plan = FencePlan::ipfs(home.0.clone()).unwrap();
        let output = planned(plan, &program)
            .unwrap()
            .arg(std::process::id().to_string())
            .output()
            .unwrap();
        let refused = libc::EACCES;
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!("own 0 0\nother -1 {refused}\nchange -1 {refused}\ncrafted -1 {refused}\n"),
            "{output:?}"
        );
    }

    /// A provider with only its pipes lowers its own limits and closes itself
    /// in. It cannot raise them again.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stdio_provider_closes_itself_in() {
        let home = TestHome::new();
        let source = home.0.join("tighten.c");
        let text = r#"
#include <errno.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <stdio.h>
#include <sys/prctl.h>
#include <sys/resource.h>
static void say(const char *name, int done) { printf("%s %d\n", name, done); }
int main(void) {
    struct rlimit files, core;
    say("read", getrlimit(RLIMIT_NOFILE, &files) | getrlimit(RLIMIT_CORE, &core));
    say("pinned", files.rlim_cur == files.rlim_max && core.rlim_max <= 1);
    struct rlimit more = {files.rlim_max + 1, files.rlim_max + 1};
    say("raise", setrlimit(RLIMIT_NOFILE, &more));
    struct rlimit none = {0, 0};
    say("lower", setrlimit(RLIMIT_NOFILE, &none));
    say("dumps", prctl(PR_SET_DUMPABLE, 0, 0, 0, 0));
    struct sock_filter keep = BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ALLOW);
    struct sock_fprog program = {1, &keep};
    say("filter", prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &program));
}
"#;
        std::fs::write(&source, text).unwrap();
        let program = home.0.join("tighten");
        let built = Command::new("cc")
            .arg("-o")
            .args([&program, &source])
            .status()
            .unwrap();
        assert!(built.success());
        let output = planned(FencePlan::StdioOnly, &program)
            .unwrap()
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "read 0\npinned 1\nraise -1\nlower 0\ndumps 0\nfilter 0\n",
            "{output:?}"
        );
    }

    /// The machine sees neither people's files nor the Home around its own.
    #[test]
    fn the_vm_host_sees_no_personal_files_and_no_outer_home() {
        let (outer, key) = home_with_key();
        let home = outer.0.join("managed-runtimes/home/home/data");
        std::fs::create_dir_all(home.join("Users/ada")).unwrap();
        let mine = home.join("Users/ada/note.txt");
        let theirs = outer.0.join("Users/note.txt");
        std::fs::create_dir(outer.0.join("Users")).unwrap();
        for note in [&mine, &theirs] {
            std::fs::write(note, b"private").unwrap();
        }
        let public = home.join("image");
        std::fs::write(&public, b"public").unwrap();
        let plan = || FencePlan::vm_host(&home, Vec::new(), Vec::new()).unwrap();
        for hidden in [&mine, &theirs, &key] {
            let read = boxed(plan(), "cat", &[hidden]);
            assert!(!read.status.success() && read.stdout.is_empty(), "{read:?}");
        }
        assert_eq!(boxed(plan(), "cat", &[&public]).stdout, b"public");
        // "collaboration" says that this Home has joined Community, and it has not.
        for own in HOME_MAKES.split_ascii_whitespace() {
            assert!(!home.join(own).exists(), "{own}");
        }
    }

    /// Nor does it see the files of agents, the stores, the key that signs a
    /// person's published apps, or how a program of this computer signs in.
    #[test]
    fn the_vm_host_sees_no_store_and_no_key_of_the_home() {
        let (home, _) = home_with_key();
        // Home has made these before it starts the machine.
        let before = [
            "signing_key",
            "ca.key",
            "tls.key",
            "collaboration/history.json",
            "AppCapsules/notes/list.txt",
            "storage/app/list.txt",
            "capability_store/revoked_tokens",
        ];
        let mut names = vec![
            "publisher/signing.key",
            "shares/signing.key",
            "enclaves/one/1",
            "backups/principal-root-upgrade-1/root-000/note.txt",
            "recovery-kit-transfer/kit.json",
            "other-services/one/files/a",
            "app-files/one",
            "app-pass-sales/one.json",
            "inspect-actions/one.json",
            "ElastOS/System/device-launch-grant.json",
            "ElastOS/System/Moves/arriving/one",
            "ElastOS/SystemServices/WalletConnect/sessions/one.json",
            "UsersAI/agent/note.txt",
            "protected-content/work",
            "ElastOS/Documents/one/document.json",
            "ElastOS/SystemServices/Library/index.json",
            "ElastOS/SystemServices/WebSpaces/one",
        ];
        let write = |name: &str| {
            let file = home.0.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b"private").unwrap();
        };
        if cfg!(target_os = "linux") {
            before.iter().for_each(|name| write(name));
        } else {
            write(names[0]);
            names.extend(["runtime-coords.json", "gateway-runtime-coords.json"]);
            names.push("model-preparation/one");
        }
        names.extend(before);
        let sh = helper_binary("sh").unwrap().canonicalize().unwrap();
        let plan = FencePlan::vm_host(&home.0, Vec::new(), Vec::new()).unwrap();
        let mut machine = planned(plan, &sh).unwrap();
        machine
            .env("PATH", "/bin:/usr/bin")
            .current_dir("/")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let mut machine = machine.spawn().unwrap();
        // Home writes them when the machine already runs.
        names.iter().for_each(|name| write(name));
        write("components.json");
        let script = names
            .iter()
            .map(|name| format!("cat '{}/{name}'; ", home.0.display()));
        let script: String = script.collect();
        let script = format!("{script} cat '{}/components.json'", home.0.display());
        use std::io::Write;
        let mut words = machine.stdin.take().unwrap();
        words.write_all(script.as_bytes()).unwrap();
        drop(words);
        let done = machine.wait_with_output().unwrap();
        assert_eq!(String::from_utf8_lossy(&done.stdout), "private", "{done:?}");
    }

    /// Browser's programs are checked against the signed release of this Home. An
    /// earlier Home has it in a folder of `ElastOS`, and nothing else shows there.
    #[test]
    fn the_vm_host_sees_the_signed_release_of_an_earlier_home() {
        let (home, _) = home_with_key();
        let place = home.0.canonicalize().unwrap().join(crate::SIGNED_RELEASE.0);
        std::fs::create_dir_all(place.join("artifacts")).unwrap();
        let sold = place.with_file_name("Library");
        std::fs::create_dir(&sold).unwrap();
        for name in ["release.json", "release-head.json", "publish-state.json"] {
            std::fs::write(place.join(name), name).unwrap();
        }
        std::fs::write(sold.join("index.json"), b"private").unwrap();
        let plan = || FencePlan::vm_host(&home.0, Vec::new(), Vec::new()).unwrap();
        for name in crate::SIGNED_RELEASE.1 {
            let read = boxed(plan(), "cat", &[&place.join(name)]);
            assert_eq!(read.stdout, name.as_bytes(), "{read:?}");
        }
        for hidden in [place.join("publish-state.json"), sold.join("index.json")] {
            let read = boxed(plan(), "cat", &[&hidden]);
            assert!(!read.status.success() && read.stdout.is_empty(), "{read:?}");
        }
        // Whoever reads the release looks at each folder on the way first.
        let mut ways = place.ancestors().take(3);
        assert!(ways.all(|way| boxed(plan(), "test", &["-d".as_ref(), way])
            .status
            .success()));
        for folder in place.ancestors().take(3) {
            let list = boxed(plan(), "ls", &[folder]);
            let list = String::from_utf8_lossy(&list.stdout).into_owned();
            let shown = [
                "SystemServices",
                "Publisher",
                "release-head.json",
                "release.json",
            ];
            assert!(list.lines().all(|name| shown.contains(&name)), "{list}");
        }
        // The machine can put no other one there.
        let copy = [home.0.join("config/a.json"), place.join("artifacts/a.json")];
        let copied = boxed(plan(), "cp", &[&copy[0], &copy[1]]);
        assert!(!copied.status.success() && !copy[1].exists(), "{copied:?}");
    }

    /// Home and Browser's machine both go by the signed release, so the machine changes
    /// it nowhere: not in its place of today, nor in the earlier one, nor in the outer Home.
    #[test]
    fn the_vm_host_cannot_change_the_signed_release_that_it_sees() {
        let (outer, _) = home_with_key();
        let (outer, public) = (
            outer.0.canonicalize().unwrap(),
            outer.0.join("config/a.json"),
        );
        let home = outer.join("managed-runtimes/home/home/data");
        let own = [&home, &outer].map(|home| home.join("installation"));
        let earlier = home.join(crate::SIGNED_RELEASE.0);
        let folders = [&earlier, &own[0], &own[1]];
        for folder in folders {
            std::fs::create_dir_all(folder).unwrap();
            for name in crate::SIGNED_RELEASE.1 {
                std::fs::write(folder.join(name), name).unwrap();
            }
        }
        let plan = || FencePlan::vm_host(&home, Vec::new(), Vec::new()).unwrap();
        // The rest of the Home takes what the machine writes, so a refusal is the box's.
        let beside = home.join("beside.json");
        assert!(boxed(plan(), "cp", &[&public, &beside]).status.success());
        for (folder, name) in folders
            .into_iter()
            .flat_map(|folder| crate::SIGNED_RELEASE.1.map(|name| (folder, name)))
        {
            let file = folder.join(name);
            let kept = |done: std::process::Output| {
                assert!(!done.status.success(), "{file:?}: {done:?}");
                assert_eq!(std::fs::read(&file).unwrap(), name.as_bytes(), "{done:?}");
            };
            assert_eq!(boxed(plan(), "cat", &[&file]).stdout, name.as_bytes());
            kept(boxed(plan(), "cp", &[&public, &file]));
            kept(boxed(plan(), "mv", &["-f".as_ref(), &beside, &file]));
            kept(boxed(plan(), "rm", &["-f".as_ref(), &file]));
            kept(boxed(plan(), "chmod", &["777".as_ref(), &file]));
        }
        for folder in &own {
            let (new, away) = (folder.join("new.json"), folder.with_extension("away"));
            assert!(!boxed(plan(), "cp", &[&public, &new]).status.success());
            assert!(!boxed(plan(), "mv", &[folder, &away]).status.success());
            assert!(!new.exists() && !away.exists());
        }
    }

    /// A person's disk has mount flags of its own, and in the box nobody may take one away.
    /// The machine starts on each such disk, and the release is as closed there as elsewhere.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_vm_host_starts_whatever_mount_flags_the_disk_has() {
        let disk = TestHome::new();
        let tests = [
            "stdio::tests::the_vm_host_sees_the_signed_release_of_an_earlier_home",
            "stdio::tests::the_vm_host_cannot_change_the_signed_release_that_it_sees",
        ];
        let script = r#"mount -t tmpfs -o "$1" none "$2" && echo "disk $(findmnt -no OPTIONS "$2")" && shift 2 && exec "$@""#;
        // Linux names each of them but "strictatime", and "relatime" where nothing was said.
        for (flags, shown) in [
            ("noatime", "noatime"),
            ("nodiratime", "nodiratime,relatime"),
            ("noatime,nodiratime", "noatime,nodiratime"),
            ("strictatime", ""),
            ("nosuid", "nosuid,relatime"),
            ("nodev", "nodev,relatime"),
            ("noexec", "noexec,relatime"),
            ("nosuid,nodev,noexec,noatime", "nosuid,nodev,noexec,noatime"),
        ] {
            let mut own = Command::new("unshare");
            own.args(["-Urm", "sh", "-c", script, "sh", flags]);
            own.arg(&disk.0).arg(std::env::current_exe().unwrap());
            own.arg("--exact").args(tests).env("TMPDIR", &disk.0);
            let done = own.output().unwrap();
            let said = String::from_utf8_lossy(&done.stdout);
            let has = said
                .lines()
                .next()
                .unwrap_or_default()
                .trim_start_matches("disk ");
            let mut has: Vec<_> = has.split(',').collect();
            has.retain(|word| word.ends_with("atime") || word.starts_with("no"));
            assert_eq!(has.join(","), shown, "{flags}: {said} {done:?}");
            assert!(said.contains("2 passed"), "{flags}: {said} {done:?}");
        }
    }

    /// A Home that opens by itself has half of its key in a folder beside it.
    #[test]
    fn the_vm_host_sees_no_half_of_the_key_beside_the_home() {
        let (outer, _) = home_with_key();
        // Both the Home of the machine and the one around it can have one.
        let home = outer.0.join("around/managed-runtimes/home/data");
        std::fs::create_dir_all(&home).unwrap();
        let halves = [&home, &outer.0.join("around")].map(|home| {
            let beside = crate::key_beside(home).unwrap();
            assert_eq!(beside.parent(), home.parent());
            std::fs::create_dir(&beside).unwrap();
            let half = beside.join("key");
            std::fs::write(&half, b"private").unwrap();
            half
        });
        let plan = || FencePlan::vm_host(&home, Vec::new(), Vec::new()).unwrap();
        for half in &halves {
            let read = boxed(plan(), "cat", &[half]);
            assert!(!read.status.success() && read.stdout.is_empty(), "{read:?}");
            std::fs::remove_dir_all(half.parent().unwrap()).unwrap();
        }
        // That folder says that the owner chose this, so no start makes one.
        assert!(boxed(plan(), "true", &[]).status.success());
        assert!(halves.iter().all(|half| !half.parent().unwrap().exists()));
    }

    /// Browser keeps the sign-ins to websites of each person on a disk of its
    /// own. The machine makes and opens that disk, also for a person who comes
    /// after its start, and it still sees nothing else of anybody.
    #[test]
    fn the_vm_host_opens_browser_disks_and_nothing_beside_them() {
        let (home, _) = home_with_key();
        let people = home.0.join("Users");
        std::fs::create_dir(&people).unwrap();
        let disks = crate::browser_disks(&home.0);
        let sh = helper_binary("sh").unwrap().canonicalize().unwrap();
        let plan = FencePlan::vm_host(&home.0, Vec::new(), Vec::new()).unwrap();
        let mut machine = planned(plan, &sh).unwrap();
        machine
            .env("PATH", "/bin:/usr/bin")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let mut machine = machine.spawn().unwrap();
        // Ada comes when the machine already runs.
        let own = people.join("ada");
        std::fs::create_dir(&own).unwrap();
        std::fs::write(own.join("note.txt"), b"private").unwrap();
        std::fs::create_dir_all(disks.join("ada")).unwrap();
        let folder = disks.join("ada/BrowserProfiles/default");
        let script = format!(
            "mkdir -p '{folder}' && printf disk > '{folder}/profile.ext4' && cat '{folder}/profile.ext4'
             cat '{own}/note.txt' '{people}/'* '{folder}/../../note.txt'; ls '{people}'; ls '{own}'
             printf no > '{own}/new'; mkdir '{own}/BrowserProfilesToo' '{people}/BrowserProfiles'
             ln '{own}/note.txt' '{folder}/note'; mv '{own}' '{folder}/ada'; exit 0",
            folder = folder.display(),
            own = own.display(),
            people = people.display(),
        );
        use std::io::Write;
        let mut words = machine.stdin.take().unwrap();
        words.write_all(script.as_bytes()).unwrap();
        drop(words);
        let done = machine.wait_with_output().unwrap();
        assert_eq!(String::from_utf8_lossy(&done.stdout), "disk", "{done:?}");
        assert_eq!(std::fs::read(folder.join("profile.ext4")).unwrap(), b"disk");
        assert_eq!(std::fs::read(own.join("note.txt")).unwrap(), b"private");
        assert!(!own.join("new").exists() && !own.join("BrowserProfilesToo").exists());
        assert!(!people.join("BrowserProfiles").exists() && !folder.join("note").exists());
    }

    /// Mounting is what the machine's own helpers do, so it must still work,
    /// and neither a mount nor another process may show the key again.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_vm_host_can_mount_and_cannot_uncover_the_key() {
        let (home, key) = home_with_key();
        let run = |script: String| {
            let plan = FencePlan::vm_host(&home.0, Vec::new(), Vec::new()).unwrap();
            planned(plan, Path::new("/bin/sh"))
                .unwrap()
                .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
                .args(["-c", &script])
                .output()
                .unwrap()
        };
        let mounted = run("unshare -Urm mount -t tmpfs none /mnt && echo mounted".into());
        assert_eq!(mounted.stdout, b"mounted\n", "{mounted:?}");
        let (key, dir) = (key.display(), home.0.join("identity"));
        let (dir, pid) = (dir.display(), std::process::id());
        for attempt in [
            format!("umount {dir}; cat {key}"),
            format!("unshare -Urm sh -c 'umount {dir}; cat {key}'"),
            format!("unshare -Urm sh -c 'mount --rbind / /mnt; cat /mnt{key}'"),
            format!("cat /proc/{pid}/root{key}"),
            format!("cat /proc/{pid}/cwd/../../../../../../../..{key}"),
        ] {
            let output = run(attempt.clone());
            assert!(output.stdout.is_empty(), "{attempt}: {output:?}");
        }
    }

    /// A program must not widen its own box by naming a Home secret in its text.
    #[test]
    fn a_script_cannot_grant_itself_a_home_secret() {
        let (home, key) = home_with_key();
        let folder = key.parent().unwrap().to_path_buf();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        let script = home.0.join("provider");
        let copy = folder.join("copy");
        let text = format!(
            "#!/bin/sh\ncat '{0}'\ncp '{0}' '{1}'\n",
            key.display(),
            copy.display()
        );
        std::fs::write(&script, text).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        for plan in [
            FencePlan::StdioOnly,
            FencePlan::exit(Vec::new()).unwrap(),
            FencePlan::availability(),
            FencePlan::protect(),
            FencePlan::WebSpace(home.0.clone()),
            FencePlan::content_block_graph(home.0.clone()).unwrap(),
            FencePlan::ipfs(home.0.clone()).unwrap(),
        ] {
            let name = format!("{plan:?}");
            let output = planned(plan, &script).unwrap().output().unwrap();
            assert!(output.stdout.is_empty(), "{name} read a secret");
            assert!(!copy.exists(), "{name} wrote beside a secret");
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
        assert!(role.writable_dirs.contains(&home.0.join("ipfs-coord")));
        assert!(!role
            .writable_dirs
            .contains(&home.0.join("ipfs-public-repo")));
        assert!(!role.writable_dirs.contains(&home.0.join("ipfs-public")));
        assert!(!role.writable_dirs.contains(&home.0));
        assert!(!role.read_dirs.contains(&home.0));
        assert!(!role.read_dirs.contains(&home.0.join("Users")));
        assert!(role.metadata_dirs.contains(&home.0));
        assert!(role.files.contains(&home.0.join("ipfs-startup.lock")));
        assert!(!role.files.contains(&home.0.join("ipfs-coords.json")));
        assert!(!role.files.contains(&home.0.join("ipfs-public-coords.json")));
        assert_eq!(
            role.preserved_env,
            vec![("ELASTOS_DATA_DIR", home.0.clone())]
        );
        assert!(role.denies.contains(&home.0.join("identity/device.key")));
        assert!(role
            .deny_trees
            .contains(&home.0.join("ElastOS/System/Auth")));
        assert!(role.deny_trees.contains(&home.0.join("providers")));
        assert!(role.deny_trees.contains(&home.0.join("did")));
        materialize(&role).unwrap();
        assert!(home.0.join("ipfs-repo").is_dir());
        assert!(home.0.join("ipfs-coord").is_dir());
        assert!(!home.0.join("ipfs-public-repo").exists());
        assert!(!home.0.join("ipfs-public").exists());
        assert!(!home.0.join("ipfs-coords.json").exists());
        assert!(!home.0.join("ipfs-public-coords.json").exists());
        assert!(!home.0.join("ipfs-coord/coords.json").exists());
        let lock = home.0.join("ipfs-startup.lock");
        assert!(lock.is_file());
        assert_eq!(lock.metadata().unwrap().mode() & 0o777, 0o600);
        assert!(!home.0.join("ipfs-public-startup.lock").exists());
    }

    #[test]
    fn public_ipfs_plan_does_not_precreate_the_repo_or_a_coord_file() {
        let home = TestHome::new();
        let plan = FencePlan::ipfs_public(home.0.clone()).unwrap();
        let role = plan.role().unwrap();
        assert_eq!(role.network, Network::Ipfs);
        assert!(role.storage);
        assert!(role.writable_dirs.contains(&home.0.join("ipfs-public")));
        assert_eq!(
            role.preserved_env,
            vec![("ELASTOS_DATA_DIR", home.0.clone())]
        );
        assert!(!role
            .writable_dirs
            .contains(&home.0.join("ipfs-public-repo")));
        assert!(role.files.is_empty());
        assert!(!role.read_dirs.contains(&home.0));
        materialize(&role).unwrap();
        assert!(home.0.join("ipfs-public").is_dir());
        assert!(!home.0.join("ipfs-public/repo").exists());
        assert!(!home.0.join("ipfs-public/coords.json").exists());
        assert!(!home.0.join("ipfs-public-repo").exists());
        assert!(!home.0.join("ipfs-public-coords.json").exists());
    }

    #[test]
    fn legacy_public_repo_is_granted_without_being_recreated() {
        let home = TestHome::new();
        let legacy = home.0.join("ipfs-public-repo");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(
            home.0.join("ipfs-public-coords.json"),
            b"{\"mode\":\"public\"}",
        )
        .unwrap();
        std::fs::write(home.0.join("ipfs-public-startup.lock"), b"public").unwrap();
        let role = FencePlan::ipfs_public(home.0.clone())
            .unwrap()
            .role()
            .unwrap();
        assert!(role.existing_writes.contains(&legacy));
        assert!(role.files.contains(&home.0.join("ipfs-public-coords.json")));
        assert!(role
            .files
            .contains(&home.0.join("ipfs-public-startup.lock")));
        assert!(!role.writable_dirs.contains(&home.0));
        let before = std::fs::read(home.0.join("ipfs-public-coords.json")).unwrap();
        let lock_before = std::fs::read(home.0.join("ipfs-public-startup.lock")).unwrap();
        materialize(&role).unwrap();
        assert_eq!(
            std::fs::read(home.0.join("ipfs-public-coords.json")).unwrap(),
            before
        );
        assert_eq!(
            std::fs::read(home.0.join("ipfs-public-startup.lock")).unwrap(),
            lock_before
        );
    }

    #[test]
    fn legacy_public_files_are_granted_after_runtime_deletes_them() {
        let home = TestHome::new();
        std::fs::create_dir_all(home.0.join("ipfs-public-repo")).unwrap();
        let coord = home.0.join("ipfs-public-coords.json");
        let lock = home.0.join("ipfs-public-startup.lock");
        assert!(!coord.exists());
        assert!(!lock.exists());
        let role = FencePlan::ipfs_public(home.0.clone())
            .unwrap()
            .role()
            .unwrap();
        assert!(role.files.contains(&coord));
        assert!(role.files.contains(&lock));
        assert!(!role.writable_dirs.contains(&home.0));
        assert!(!role.existing_writes.contains(&home.0));
        assert!(role.files.iter().all(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_none_or(|name| !name.ends_with(".tmp"))
        }));
        materialize(&role).unwrap();
        assert!(coord.is_file());
        assert!(lock.is_file());
        assert_eq!(coord.metadata().unwrap().mode() & 0o777, 0o600);
        assert_eq!(lock.metadata().unwrap().mode() & 0o777, 0o600);
        assert!(!home.0.join("ipfs-public-coords.tmp").exists());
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
        let coord_dir = home.0.join("ipfs-coord");
        std::fs::create_dir_all(&coord_dir).unwrap();
        std::os::unix::fs::symlink("elsewhere", coord_dir.join("coords.json")).unwrap();
        assert_eq!(
            FencePlan::content_block_graph(home.0.clone()).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        std::fs::remove_file(coord_dir.join("coords.json")).unwrap();
        let plan = FencePlan::content_block_graph(home.0.clone()).unwrap();
        let role = plan.role().unwrap();
        assert_eq!(role.network, Network::Loopback);
        assert!(role.read_dirs.contains(&coord_dir));
        assert!(role.read_files.is_empty());
        assert!(!role.files.contains(&home.0.join("ipfs-coords.json")));
        assert!(!role.writable_dirs.contains(&home.0));
        assert!(!role.read_dirs.contains(&home.0));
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
        let loose_name = format!("pools/{}", "cd".repeat(32));
        let loose = base.join(&loose_name);
        owner_only(&inactive);
        owner_only(&pool);
        owner_only(&loose);
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o755)).unwrap();
        let names = vec![
            "inactive".to_string(),
            format!("pools/{}", "ab".repeat(32)),
            loose_name,
        ];
        let plan = FencePlan::custody(home.0.clone(), base.clone(), Some(names)).unwrap();
        let role = plan.role().unwrap();
        assert_eq!(role.network, Network::None);
        assert!(!role.children);
        assert!(role
            .existing_writes
            .contains(&inactive.canonicalize().unwrap()));
        assert!(role.existing_writes.contains(&pool.canonicalize().unwrap()));
        assert!(!role
            .existing_writes
            .iter()
            .any(|path| path.ends_with(format!("pools/{}", "cd".repeat(32)))));
        assert!(!role.existing_writes.contains(&base));
        assert!(!role.existing_writes.contains(&home.0));
        assert!(role.writable_dirs.is_empty());
        assert!(role.denies.contains(&home.0.join("identity/device.key")));
        assert!(role
            .deny_trees
            .contains(&home.0.join("ElastOS/SystemServices/Wallet")));
        let inactive_root = inactive.canonicalize().unwrap();
        assert!(role.metadata_literals.contains(&home.0));
        assert!(role
            .metadata_literals
            .iter()
            .any(|dir| dir.as_path() == inactive_root.parent().unwrap()));
        assert!(!role.metadata_literals.contains(&inactive_root));
        assert!(role.metadata_literals.iter().all(|dir| {
            role.existing_writes
                .iter()
                .any(|root| root.starts_with(dir))
        }));
        assert!(!role
            .metadata_literals
            .iter()
            .any(|dir| role.existing_writes.contains(dir)));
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
    fn a_shell_fixture_writes_its_scratch_and_not_the_home() {
        let home = TestHome::new();
        let identity = home.0.join("identity");
        std::fs::create_dir_all(&identity).unwrap();
        std::fs::write(identity.join("device.key"), b"private").unwrap();
        let scratch = home.0.join("scratch");
        std::fs::create_dir(&scratch).unwrap();
        std::fs::set_permissions(&scratch, std::fs::Permissions::from_mode(0o700)).unwrap();
        let script = scratch.join("provider.sh");
        let log = scratch.join("out");
        let secret = home.0.join("secret");
        std::fs::write(&secret, b"no").unwrap();
        let leak = scratch.join("leak");
        let body = format!(
            "#!/bin/sh\nprintf ok > '{}'\nif [ -r '{}' ]; then printf leaked > '{}'; fi\n",
            log.display(),
            secret.display(),
            leak.display()
        );
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut command = planned(FencePlan::StdioOnly, &script).unwrap();
        let output = command.output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert!(!stderr.contains("Operation not permitted"), "{stderr}");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "ok");
        assert!(!leak.exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn shell_keeps_its_script_and_stdio_separate_and_cannot_open_home_files() {
        let home = TestHome::new();
        let scratch = home.0.join("scratch");
        std::fs::create_dir(&scratch).unwrap();
        std::fs::set_permissions(&scratch, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir(home.0.join("identity")).unwrap();
        std::fs::write(home.0.join("identity/device.key"), b"private").unwrap();
        let secret = home.0.join("secret");
        std::fs::write(&secret, b"private\n").unwrap();
        let script = scratch.join("provider.sh");
        let log = scratch.join("requests");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nset -eu\npwd\nexec 3>>'{}'\nIFS= read -r line\nprintf '%s' \"$line\" >&3\nif read -r value < '{}'; then exit 1; fi\nprintf ok\n",
                log.display(),
                secret.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut child = planned(FencePlan::StdioOnly, &script)
            .unwrap()
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"init\n").unwrap();
        let output = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert!(!stderr.contains("getcwd"), "{stderr}");
        assert!(
            stderr
                .lines()
                .any(|line| line.contains(secret.to_str().unwrap())
                    && line.contains("Permission denied")),
            "{stderr}"
        );
        assert_eq!(
            output.stdout,
            format!("{}\nok", scratch.display()).as_bytes()
        );
        assert_eq!(std::fs::read(&log).unwrap(), b"init");
    }

    #[test]
    fn a_script_in_an_unresolved_temp_dir_appends_its_log() {
        let home = TestHome::new();
        let mut root = home.0.clone();
        if let Ok(rest) = root.strip_prefix("/private") {
            root = PathBuf::from("/").join(rest);
        }
        let log = root.join("requests");
        std::fs::set_permissions(&home.0, std::fs::Permissions::from_mode(0o755)).unwrap();
        let copies = home.0.join("provider-copies/elastos-provider-test");
        std::fs::create_dir_all(&copies).unwrap();
        let script = copies.join("provider");
        std::fs::write(
            &script,
            format!("#!/bin/sh\nset -eu\nprintf ok >> '{}'\n", log.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut command = planned(FencePlan::StdioOnly, &script).unwrap();
        let output = command.output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr} path {}", log.display());
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "ok");
    }

    #[test]
    fn a_script_runs_python3_and_writes_its_scratch() {
        let home = TestHome::new();
        let scratch = home.0.join("py");
        std::fs::create_dir(&scratch).unwrap();
        std::fs::set_permissions(&scratch, std::fs::Permissions::from_mode(0o755)).unwrap();
        let script = scratch.join("provider.sh");
        let log = scratch.join("out");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nexec /usr/bin/python3 -c 'open(\"{}\", \"w\").write(\"ok\")'\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut command = planned(FencePlan::StdioOnly, &script).unwrap();
        let output = command.output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "ok");
    }

    #[test]
    fn a_world_writable_scratch_does_not_receive_a_write() {
        let home = TestHome::new();
        let scratch = home.0.join("open");
        std::fs::create_dir(&scratch).unwrap();
        std::fs::set_permissions(&scratch, std::fs::Permissions::from_mode(0o777)).unwrap();
        let script = scratch.join("provider.sh");
        let log = scratch.join("out");
        std::fs::write(
            &script,
            format!("#!/bin/sh\nset -eu\nprintf ok > '{}'\n", log.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut command = planned(FencePlan::StdioOnly, &script).unwrap();
        let output = command.output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{stderr}");
        let denial = if cfg!(target_os = "linux") {
            "Permission denied" // EACCES
        } else {
            "Operation not permitted" // EPERM
        };
        let path = log.to_str().unwrap();
        assert!(
            stderr
                .lines()
                .any(|line| line.contains(path) && line.contains(denial)),
            "{stderr}"
        );
        assert!(!log.exists());
    }

    #[test]
    fn a_script_interpreter_outside_bin_refuses_the_start() {
        let home = TestHome::new();
        let shell = home.0.join("sh");
        std::fs::copy("/bin/sh", &shell).unwrap();
        let shebang = format!("#!{}", shell.display());
        assert_eq!(shell_interpreter(&shebang), Err(CONFINEMENT_REFUSAL));

        let script = home.0.join("provider.sh");
        std::fs::write(&script, format!("{shebang}\nprintf ok\n")).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            planned(FencePlan::StdioOnly, &script).err(),
            Some(CONFINEMENT_REFUSAL)
        );
    }

    #[test]
    fn a_script_using_env_as_interpreter_refuses_the_start() {
        let home = TestHome::new();
        let script = home.0.join("provider.sh");
        std::fs::write(&script, "#!/usr/bin/env sh\nprintf ok\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            planned(FencePlan::StdioOnly, &script).err(),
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
    fn a_checked_copy_replaces_the_installed_program_in_the_plan() {
        let copy = PathBuf::from("/private-copy/tool");
        let installed = PathBuf::from("/installed/tool");
        let mut tunnel = FencePlan::Tunnel(TunnelPlan {
            cloudflared: Some(installed.clone()),
        });
        tunnel.start_checked_copy("kubo", copy.clone());
        assert_eq!(
            tunnel.role().unwrap().executables,
            std::slice::from_ref(&installed)
        );
        tunnel.start_checked_copy("cloudflared", copy.clone());
        assert_eq!(
            tunnel.role().unwrap().executables,
            std::slice::from_ref(&copy)
        );
        let mut media = FencePlan::Media(MediaPlan {
            staging: "/staging".into(),
            ffmpeg: installed.clone(),
            ffprobe: installed.clone(),
        });
        media.start_checked_copy("ffmpeg", copy.clone());
        assert_eq!(media.role().unwrap().executables, [copy.clone(), installed]);
        media.start_checked_copy("ffprobe", copy.clone());
        assert_eq!(media.role().unwrap().executables, [copy.clone(), copy]);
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
        let decoy = home.0.join("decoy");
        let decoy_bin = decoy.join(".local/share/elastos/bin");
        std::fs::create_dir_all(&decoy_bin).unwrap();
        std::fs::write(decoy_bin.join("cloudflared"), b"decoy").unwrap();
        let absent = resolve_cloudflared_from(
            &home.0.join("empty-dir/empty-provider"),
            None,
            // A program of that name in the user's own folders is not ours.
            |name| (name == "HOME").then(|| decoy.display().to_string()),
        )
        .unwrap();
        assert!(absent.is_none());
        // No resolved binary: the provider still answers init, with no exec
        // and no network. Building this role from the struct is the case the
        // environment lookup does not reach when a binary exists on the host.
        let unresolved = FencePlan::Tunnel(TunnelPlan { cloudflared: None });
        let unresolved_role = unresolved.role().unwrap();
        assert_eq!(unresolved_role.network, Network::None);
        assert!(!unresolved_role.children);
        assert!(unresolved_role.executables.is_empty());
        assert!(unresolved_role.preserved_env.is_empty());
        let sibling = home.0.join("bin-dir/cloudflared");
        std::fs::create_dir_all(sibling.parent().unwrap()).unwrap();
        std::fs::write(&sibling, b"tool").unwrap();
        let found =
            resolve_cloudflared_from(&home.0.join("bin-dir/tunnel-provider"), None, |_| None)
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
        let marked = home.0.join("marked-home");
        std::fs::create_dir_all(&marked).unwrap();
        std::fs::write(marked.join("runtime-coords.json"), b"{}").unwrap();
        assert_eq!(FencePlan::site(marked).err(), Some(CONFINEMENT_REFUSAL));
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
        assert!(role.threads);
        assert!(!role.children);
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

    #[test]
    fn browser_root_under_tmp_resolves_once_and_materializes() {
        let name = format!("elastos-evzs-j-{}", std::process::id());
        let configured = PathBuf::from("/tmp").join(&name);
        let _ = std::fs::remove_dir_all(Path::new("/tmp").join(&name));
        let _ = std::fs::remove_dir_all(Path::new("/private/tmp").join(&name));
        let plan =
            FencePlan::browser_engine(Vec::new(), Vec::new(), vec![configured.clone()]).unwrap();
        let role = plan.role().unwrap();
        let expected = Path::new("/tmp").canonicalize().unwrap().join(&name);
        assert_eq!(role.writable_dirs, vec![expected.clone()]);
        materialize(&role).unwrap();
        assert!(expected.is_dir());
        let mode = expected.metadata().unwrap().mode() & 0o777;
        assert_eq!(mode, 0o700);
        std::fs::remove_dir_all(&expected).unwrap();
    }

    #[test]
    fn browser_root_refuses_a_symlink_below_the_resolved_root() {
        let name = format!("elastos-evzs-link-{}", std::process::id());
        let parent = Path::new("/tmp").join(&name);
        let _ = std::fs::remove_dir_all(&parent);
        std::fs::create_dir_all(&parent).unwrap();
        std::os::unix::fs::symlink("/usr", parent.join("link")).unwrap();
        let configured = parent.join("link").join("child");
        assert_eq!(
            FencePlan::browser_engine(Vec::new(), Vec::new(), vec![configured]).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        std::fs::remove_dir_all(Path::new("/tmp").canonicalize().unwrap().join(&name)).unwrap();
    }

    #[test]
    fn socket_parent_cannot_be_the_temp_root() {
        assert_eq!(
            FencePlan::browser_engine(
                Vec::new(),
                vec![PathBuf::from("/tmp/elastos-browser-test.sock")],
                Vec::new()
            )
            .err(),
            Some(CONFINEMENT_REFUSAL)
        );
        let name = format!("elastos-ipc-{}", std::process::id());
        let dir = PathBuf::from("/tmp").join(&name);
        let _ = std::fs::remove_dir_all(&dir);
        let socket = dir.join("control.sock");
        let plan = FencePlan::browser_engine(Vec::new(), vec![socket], Vec::new()).unwrap();
        let role = plan.role().unwrap();
        let expected = Path::new("/tmp").canonicalize().unwrap().join(&name);
        assert_eq!(role.socket_dirs, vec![expected]);
        assert!(role
            .sockets
            .iter()
            .all(|path| !is_temp_root(path.parent().unwrap())));
        std::fs::remove_dir_all(Path::new("/tmp").canonicalize().unwrap().join(&name)).ok();
    }

    #[test]
    fn exit_plan_keeps_no_unix_socket_grant() {
        let socket = PathBuf::from("/tmp/elastos-exit-test.sock");
        let plan = FencePlan::exit(vec![socket]).unwrap();
        let role = plan.role().unwrap();
        assert_eq!(role.network, Network::Exit);
        assert!(role.sockets.is_empty());
        assert!(role.socket_dirs.is_empty());
        assert!(!network_listens(role.network));
    }

    #[test]
    fn loopback_and_egress_policies_stay_distinct() {
        assert!(network_is_tcp_only(Network::Loopback));
        assert!(network_is_tcp_only(Network::LoopbackBind));
        assert!(!network_is_tcp_only(Network::Exit));
        assert!(!network_is_tcp_only(Network::Ipfs));
        assert!(network_needs_address_check(Network::Loopback));
        assert!(network_needs_address_check(Network::LoopbackBind));
        assert!(!network_needs_address_check(Network::Exit));
        assert!(!network_listens(Network::Exit));
        assert!(!network_listens(Network::Loopback));
        assert!(network_listens(Network::LoopbackBind));
        assert!(network_listens(Network::Ipfs));
        assert!(helper_stdio_syscalls().contains(&"pipe2"));
        assert!(helper_stdio_syscalls().contains(&"dup2"));
        assert!(helper_stdio_syscalls().contains(&"dup3"));
        assert_eq!(linux_syscall_number("dup2", "x86_64"), Some(33));
        assert_eq!(linux_syscall_number("dup2", "aarch64"), None);
        assert_eq!(linux_syscall_number("vfork", "x86_64"), Some(58));
        assert_eq!(linux_syscall_number("vfork", "aarch64"), None);
        assert_eq!(linux_syscall_number("epoll_wait", "x86_64"), Some(232));
        assert_eq!(linux_syscall_number("epoll_wait", "aarch64"), None);
        assert_eq!(linux_syscall_number("renameat", "x86_64"), Some(264));
        assert_eq!(linux_syscall_number("renameat", "aarch64"), Some(38));
        assert!(thread_event_syscalls().contains(&"clone"));
        assert!(!thread_event_syscalls().contains(&"fork"));
        assert!(!helper_stdio_syscalls().contains(&"fork"));
        assert!(thread_event_syscalls().contains(&"epoll_create1"));
        assert!(thread_event_syscalls().contains(&"eventfd2"));
        assert!(provider_runtime_syscalls().contains(&"flock"));
        assert!(provider_runtime_syscalls().contains(&"fsync"));
        assert!(provider_runtime_syscalls().contains(&"getdents64"));
        assert!(allowed_fcntl_commands().contains(&"F_SETFD"));
        assert!(allowed_fcntl_commands().contains(&"F_SETFL"));
        assert!(allowed_fcntl_commands().contains(&"F_SETLK"));
    }

    #[test]
    fn loopback_notification_denies_with_a_negative_errno_and_copies_addresses() {
        let denied = loopback_reply(LoopbackAction::Deny, 0);
        assert!(denied.error < 0);
        assert_eq!(denied.error, -libc::EACCES);
        assert_eq!(denied.flags, 0);
        assert_eq!(denied.val, 0);
        let connected = loopback_sendto_action(0, 0);
        assert_eq!(connected, LoopbackAction::ContinueConnected);
        assert_eq!(loopback_reply(connected, 0).flags, LOOPBACK_CONTINUE);
        assert_eq!(loopback_reply(connected, 0).error, 0);
        let addressed = loopback_sendto_action(0x1000, 16);
        assert_eq!(addressed, LoopbackAction::Emulate);
        let wrote = loopback_reply(addressed, 4);
        assert_eq!(wrote.flags, 0);
        assert_eq!(wrote.val, 4);
        assert_eq!(wrote.error, 0);
        let refused = loopback_reply(addressed, -(libc::ECONNREFUSED as i64));
        assert_eq!(refused.error, -libc::ECONNREFUSED);
        assert_eq!(refused.flags, 0);
        assert_eq!(loopback_sendto_action(0, 16), LoopbackAction::Deny);
        assert_eq!(loopback_sendto_action(0x1000, 0), LoopbackAction::Deny);
        let connect = LoopbackCall {
            number: 2,
            connect: 2,
            bind: 3,
            sendto: 4,
            sendmsg: 5,
            address: 0x1000,
            length: 16,
        };
        assert_eq!(
            loopback_notification_action(connect),
            LoopbackAction::Emulate
        );
        let bind = LoopbackCall {
            number: 3,
            ..connect
        };
        assert_eq!(loopback_notification_action(bind), LoopbackAction::Emulate);
        let sendmsg = LoopbackCall {
            number: 5,
            address: 0,
            length: 0,
            ..connect
        };
        assert_eq!(
            loopback_notification_action(sendmsg),
            LoopbackAction::Emulate
        );
        assert_eq!(
            loopback_reply(loopback_notification_action(sendmsg), 4).flags,
            0
        );
        let sendto = LoopbackCall {
            number: 4,
            address: 0,
            length: 0,
            ..connect
        };
        assert_eq!(
            loopback_notification_action(sendto),
            LoopbackAction::ContinueConnected
        );
        assert!(!sockaddr_bytes_are_loopback(&[2, 0, 0, 0, 0, 0, 0, 0]));
        assert!(sockaddr_bytes_are_loopback(&[2, 0, 0, 0, 127, 0, 0, 1]));
        assert!(sockaddr_bytes_are_loopback(&[2, 0, 0, 0, 127, 1, 2, 3]));
        assert!(!sockaddr_bytes_are_loopback(&[2, 0, 0, 0, 203, 0, 113, 1]));
        let mut v6 = [0u8; 28];
        v6[0] = 10;
        v6[23] = 1;
        assert!(sockaddr_bytes_are_loopback(&v6));
        v6[23] = 2;
        assert!(!sockaddr_bytes_are_loopback(&v6));
    }

    #[test]
    fn socket_dir_must_already_be_private_when_it_exists() {
        struct RemoveDir(PathBuf);
        impl Drop for RemoveDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let base = Path::new("/tmp").canonicalize().unwrap();
        let name = format!("elastos-ipc-mode-{}", std::process::id());
        let dir = base.join(&name);
        let _remove = RemoveDir(dir.clone());
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        let socket = dir.join("control.sock");
        assert_eq!(
            FencePlan::browser_engine(Vec::new(), vec![socket.clone()], Vec::new()).err(),
            Some(CONFINEMENT_REFUSAL)
        );
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let plan = FencePlan::browser_engine(Vec::new(), vec![socket], Vec::new()).unwrap();
        let role = plan.role().unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(materialize(&role).err(), Some(CONFINEMENT_REFUSAL));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        materialize(&role).unwrap();
        assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
        std::fs::remove_dir_all(&dir).unwrap();
        materialize(&role).unwrap();
        assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
    }

    #[test]
    fn executable_tree_keeps_an_existing_directory_mode() {
        let home = TestHome::new();
        let bin = home.0.join("bin");
        std::fs::create_dir(&bin).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut role = Role::default();
        role.executable_trees.push(bin.clone());
        materialize(&role).unwrap();
        assert_eq!(bin.metadata().unwrap().mode() & 0o777, 0o755);
    }
}
