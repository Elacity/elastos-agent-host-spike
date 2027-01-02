//! The model provider owns its journal and reads a metadata projection only.
#[cfg(any(target_os = "linux", target_os = "macos"))]
use super::bridge::BridgeError;
#[cfg(any(target_os = "linux", target_os = "macos", test))]
use super::bridge::ProviderConfig;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use super::os_entry::CheckedDirectory;
#[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
use std::collections::BTreeSet;
use std::{fs, os::unix::fs::MetadataExt, path::PathBuf};
#[cfg(any(target_os = "linux", target_os = "macos", test))]
use std::{
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::Path,
};

pub(super) struct ModelInputs {
    pub roots: [(PathBuf, u64, u64); 2],
    pub sockets: Vec<PathBuf>,
    /// Linux: the helper starts in a network space of its own.
    pub own_network: bool,
    /// The helper's end of the channel that brings it Runtime's connections.
    #[cfg(target_os = "linux")]
    pub connections: std::os::fd::OwnedFd,
}
/// The longest name of the helper's sockets.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) const HOSTED_SOCKET: &str = "hosted.sock";

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn can_name_a_socket(path: &Path) -> bool {
    // Only the macOS box writes this path into a profile.
    let any = cfg!(target_os = "linux");
    let plain = |byte: u8| any || byte.is_ascii_alphanumeric() || b"/._-".contains(&byte);
    path.to_str()
        .is_some_and(|path| path.len() < 104 && path.bytes().all(plain))
}

/// Where the helper's sockets go: `usual`, or `short` when they cannot be named
/// there. The engine's own socket is in the short one always.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn broker_ipc_root(usual: &Path, short: &Path) -> Result<PathBuf, BridgeError> {
    let usual = fs::canonicalize(usual).map_err(BridgeError::Spawn)?;
    if can_name_a_socket(&usual.join("em-123456").join(HOSTED_SOCKET)) {
        return Ok(usual);
    }
    let short = fs::canonicalize(short).map_err(BridgeError::Spawn)?;
    if super::engine_plan::keeps_an_owned_child(&short) == Ok(true) {
        return Ok(short);
    }
    let why = "model start refused: no safe folder for its sockets";
    Err(BridgeError::Refused(why.into()))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn broker_ipc_dir() -> Result<(tempfile::TempDir, fs::File), BridgeError> {
    let root = broker_ipc_root(&std::env::temp_dir(), Path::new("/tmp"))?;
    let ipc_dir = tempfile::Builder::new()
        .prefix("em-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root)
        .map_err(BridgeError::Spawn)?;
    let ipc_lock = super::checked_executable::create_ipc_liveness_lock(ipc_dir.path())
        .map_err(|error| BridgeError::Refused(format!("model start refused: {error}")))?;
    Ok((ipc_dir, ipc_lock))
}

/// Starts the model provider, on a host that gives no private namespace without
/// one. Such a host refuses the engine as well, and this provider is the one that
/// tells the person why.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn start_where_possible<T>(
    plan: &mut ModelInputs,
    mut start: impl FnMut(&ModelInputs) -> Result<T, String>,
) -> Result<T, String> {
    match start(plan) {
        Err(reason) if plan.own_network && super::engine_plan::host_gives_no_namespace(&reason) => {
            tracing::warn!(%reason, "the model provider shares the host's network space");
            plan.own_network = false;
            start(plan)
        }
        started => started,
    }
}

impl ModelInputs {
    #[cfg(any(target_os = "linux", target_os = "macos", test))]
    pub(super) fn new(config: &ProviderConfig, sockets: Vec<PathBuf>) -> Result<Self, String> {
        let base = Path::new(&config.base_path);
        if fs::canonicalize(base).ok().as_deref() != Some(base) {
            return Err("model start refused: aliased Runtime root".into());
        }
        let root = base.join("providers/model-provider");
        let journal = root.join("journal");
        if config.extra["journal_dir"].as_str() != journal.to_str() {
            return Err("model start refused: journal binding differs".into());
        }
        let mut roots = Vec::new();
        for path in [
            base.join("providers"),
            root.clone(),
            journal,
            root.join("admitted"),
        ] {
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.to_string()),
            }
            let meta = fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
            if !meta.is_dir()
                || fs::canonicalize(&path).ok().as_ref() != Some(&path)
                || meta.uid() != unsafe { libc::geteuid() }
                || meta.mode() & 0o022 != 0
            {
                return Err("model start refused: unsafe storage root".into());
            }
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .map_err(|error| error.to_string())?;
            if path.parent() == Some(root.as_path()) {
                roots.push((path, meta.dev(), meta.ino()));
            }
        }
        Ok(Self {
            roots: roots
                .try_into()
                .map_err(|_| "model start refused: roots unavailable")?,
            #[cfg(target_os = "linux")]
            connections: elastos_common::handed_socket::serve(sockets.clone())
                .map_err(|error| error.to_string())?,
            sockets,
            own_network: true,
        })
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn root(&self) -> CheckedDirectory<'_> {
        CheckedDirectory {
            path: &self.roots[0].0,
            dev: self.roots[0].1,
            ino: self.roots[0].2,
        }
    }
    pub(super) fn check(&self) -> Result<(), String> {
        if self
            .sockets
            .iter()
            .any(|path| !path.is_absolute() || path.as_os_str().len() >= 104)
        {
            return Err("model start refused: invalid broker socket".into());
        }
        for entry in fs::read_dir(&self.roots[1].0).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let meta = fs::symlink_metadata(entry.path()).map_err(|error| error.to_string())?;
            if !meta.is_file()
                || meta.file_type().is_symlink()
                || meta.nlink() != 1
                || meta.len() > 4096
            {
                return Err("model start refused: projection contains a payload or link".into());
            }
            let value: serde_json::Value =
                serde_json::from_slice(&fs::read(entry.path()).map_err(|error| error.to_string())?)
                    .map_err(|_| "model start refused: projection is not metadata")?;
            let id = value["offer_id"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 128)
                .ok_or("model start refused: invalid projection ID")?;
            use sha2::{Digest, Sha256};
            if value["schema"] != "elastos.model-offer-projection/v1"
                || value.as_object().is_none_or(|object| object.len() != 4)
                || entry.file_name().to_str()
                    != Some(format!("{}.json", hex::encode(Sha256::digest(id.as_bytes()))).as_str())
            {
                return Err("model start refused: invalid projection binding".into());
            }
            for key in ["engine_sha256", "weight_sha256"] {
                if !value[key].is_null()
                    && value[key]
                        .as_str()
                        .and_then(|s| s.strip_prefix("sha256:"))
                        .is_none_or(|s| {
                            s.len() != 64
                                || !s
                                    .bytes()
                                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                        })
                {
                    return Err("model start refused: invalid projection digest".into());
                }
            }
        }
        for (path, dev, ino) in &self.roots {
            let meta = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
            if !meta.is_dir()
                || (meta.dev(), meta.ino()) != (*dev, *ino)
                || fs::canonicalize(path).ok().as_ref() != Some(path)
            {
                return Err("model start refused: storage identity changed".into());
            }
        }
        Ok(())
    }
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    pub(super) fn render(&self, binary: &Path) -> Result<String, String> {
        self.check()?;
        fn literal(path: &Path) -> Result<String, String> {
            let text = path
                .to_str()
                .filter(|s| !s.contains(['"', '\\', '\n', '\r', '\0']))
                .ok_or("model start refused: invalid plan path")?;
            Ok(format!("\"{text}\""))
        }
        let mut profile = String::from("(version 1)\n(deny default)\n(deny network*)\n(allow sysctl-read)\n(allow file-read-data (literal \"/\"))\n(allow file-read* (subpath \"/usr/lib\") (subpath \"/System/Library\") (literal \"/dev/urandom\") (literal \"/dev/null\"))\n(allow file-write-data (literal \"/dev/null\"))\n");
        profile.push_str(&format!(
            "(allow process-exec (literal {}))\n(allow file-read* (literal {}))\n",
            literal(binary)?,
            literal(binary)?
        ));
        for (index, (path, _, _)) in self.roots.iter().enumerate() {
            let access = if index == 0 {
                "file-read* file-write*"
            } else {
                "file-read*"
            };
            profile.push_str(&format!("(allow {access} (subpath {}))\n", literal(path)?));
        }
        let mut ancestors = BTreeSet::new();
        for (path, _, _) in &self.roots {
            ancestors.extend(path.ancestors().skip(1));
        }
        ancestors.extend(binary.ancestors().skip(1));
        for path in ancestors {
            profile.push_str(&format!(
                "(allow file-read-metadata (literal {}))\n",
                literal(path)?
            ));
        }
        for path in &self.sockets {
            profile.push_str(&format!(
                "(allow network-outbound (literal {}))\n",
                literal(path)?
            ));
        }
        Ok(profile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The usual folder as long as every socket can have a name there, then the
    /// short one, and that one only when nobody else can change what lies in it.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn the_sockets_of_the_ai_helper_go_where_they_can_be_named() {
        // Closed, whatever the person's umask is.
        let closed = fs::Permissions::from_mode(0o700);
        let mut top = tempfile::Builder::new();
        let top = top.permissions(closed).tempdir_in("/tmp").unwrap();
        let top = top.path().canonicalize().unwrap();
        let make = |name: &str| {
            let folder = top.join(name);
            fs::DirBuilder::new().mode(0o700).create(&folder).unwrap();
            folder
        };
        let short = make("s");
        let root = |usual: &Path| broker_ipc_root(usual, &short);
        let longest = "/em-123456/hosted.sock";
        let of_length = |length: usize| make(&"t".repeat(length - top.as_os_str().len() - 1));
        let fits = of_length(103 - longest.len());
        assert_eq!(root(&fits).unwrap(), fits);
        let long = of_length(104 - longest.len());
        assert_eq!(root(&long).unwrap(), short);
        // Only the box of the Mac cannot write this one down.
        let spaced = make("a b");
        let there = if cfg!(target_os = "linux") {
            &spaced
        } else {
            &short
        };
        assert_eq!(&root(&spaced).unwrap(), there);
        // What is not there is not taken for a folder that is too long.
        let missing = root(&top.join("missing")).unwrap_err();
        assert!(matches!(missing, BridgeError::Spawn(_)), "{missing}");
        fs::set_permissions(&short, fs::Permissions::from_mode(0o777)).unwrap();
        let open = root(&long).unwrap_err().to_string();
        assert!(open.contains("no safe folder for its sockets"), "{open}");
        assert_eq!(root(&fits).unwrap(), fits);
    }

    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[test]
    fn model_profile_denies_fork_at_runtime() {
        use elastos_common::test_process::TestCommand as _;
        use std::process::Command;
        let home = tempfile::tempdir_in("/private/tmp").unwrap();
        let base = home.path().canonicalize().unwrap();
        let binary = base.join("fork-probe");
        let source = base.join("fork-probe.c");
        fs::write(
            &source,
            r#"#include <errno.h>
#include <stdio.h>
#include <unistd.h>
#include <sys/wait.h>
int main(void) {
    errno = 0;
    pid_t pid = fork();
    int error = errno;
    if (pid == 0) _exit(0);
    if (pid > 0) waitpid(pid, 0, 0);
    printf("fork=%d errno=%d\n", pid < 0 ? -1 : 1, error);
    return 0;
}
"#,
        )
        .unwrap();
        let compiled = Command::new("/usr/bin/cc")
            .arg(&source)
            .arg("-o")
            .arg(&binary)
            .test_output()
            .unwrap();
        assert!(compiled.status.success(), "{compiled:?}");
        let control = Command::new(&binary).test_output().unwrap();
        assert!(control.status.success(), "{control:?}");
        assert_eq!(control.stdout, b"fork=1 errno=0\n");
        let config = ProviderConfig {
            base_path: base.to_str().unwrap().into(),
            extra: serde_json::json!({"journal_dir":base.join("providers/model-provider/journal")}),
            ..Default::default()
        };
        let profile = ModelInputs::new(&config, vec![])
            .unwrap()
            .render(&binary)
            .unwrap();
        assert!(!profile.contains("process-fork"));
        for (text, expected) in [
            (profile.clone(), b"fork=-1 errno=1\n".as_slice()),
            (
                profile + "(allow process-fork)\n",
                b"fork=1 errno=0\n".as_slice(),
            ),
        ] {
            let policy = base.join("probe.sb");
            fs::write(&policy, text).unwrap();
            let result = Command::new("/usr/bin/sandbox-exec")
                .arg("-f")
                .arg(&policy)
                .arg(&binary)
                .test_output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            assert!(result.stderr.is_empty(), "{result:?}");
            assert_eq!(result.stdout, expected, "{result:?}");
        }
    }

    #[test]
    fn r10_model_storage_ancestors_are_private_before_projection() {
        for existing in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let base = home.path().canonicalize().unwrap();
            if existing {
                fs::create_dir_all(base.join("providers/model-provider")).unwrap();
                for part in ["providers", "providers/model-provider"] {
                    fs::set_permissions(base.join(part), fs::Permissions::from_mode(0o755))
                        .unwrap();
                }
            }
            let config = ProviderConfig {
                base_path: base.to_str().unwrap().into(),
                extra: serde_json::json!({"journal_dir":base.join("providers/model-provider/journal")}),
                ..Default::default()
            };
            let plan = ModelInputs::new(&config, vec![]).unwrap();
            plan.check().unwrap();
            #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
            {
                let profile = plan.render(&base.join("model-provider")).unwrap();
                assert!(profile.contains("(subpath \"/System/Library\")"));
                assert!(!profile.contains("(subpath \"/System\")"));
                assert!(!profile.contains("process-fork"));
            }
            for part in [
                "providers",
                "providers/model-provider",
                "providers/model-provider/journal",
                "providers/model-provider/admitted",
            ] {
                assert_eq!(
                    fs::metadata(base.join(part)).unwrap().mode() & 0o777,
                    0o700,
                    "{part}"
                );
            }
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod start_tests {
    use super::*;
    use crate::provider::engine_plan::NETWORK_ISOLATION_UNAVAILABLE;

    /// Only a host without namespaces gets a second start, and only one.
    #[test]
    fn a_host_without_namespaces_gets_one_start_without_them() {
        for (reason, starts) in [
            (NETWORK_ISOLATION_UNAVAILABLE, 2),
            ("engine start refused: the private network namespace could not be created: errno 28", 2),
            ("landlock install refused: errno 22", 1),
        ] {
            for second in [Ok(()), Err(reason.to_string())] {
                let mut plan = ModelInputs {
                    roots: [(PathBuf::new(), 0, 0), (PathBuf::new(), 0, 0)],
                    sockets: Vec::new(),
                    own_network: true,
                    #[cfg(target_os = "linux")]
                    connections: std::fs::File::open("/dev/null").unwrap().into(),
                };
                let mut seen = Vec::new();
                let answer = start_where_possible(&mut plan, |plan| {
                    seen.push(plan.own_network);
                    match plan.own_network {
                        true => Err(reason.to_string()),
                        false => second.clone(),
                    }
                });
                assert_eq!(seen, [true, false][..starts]);
                assert_eq!(answer.is_ok(), starts == 2 && second.is_ok());
            }
        }
    }
}
