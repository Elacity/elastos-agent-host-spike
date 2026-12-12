//! Runtime-owned confinement rights for the three B3 providers.

#[derive(Clone, Copy)]
pub(super) struct RightRow {
    pub id: &'static str,
    pub rules: &'static [&'static str],
    pub linux_syscalls: &'static str,
}

pub(super) static RIGHTS: &[RightRow] = &[
    RightRow {
        id: "storage",
        rules: &[
            r#"(allow file-read* (literal (param "STORAGE_PARENT")))"#,
            r#"(allow file-read* file-write* (subpath (param "STORAGE_ROOT")))"#,
        ],
        linux_syscalls: concat!(
            "faccessat fchmod fdatasync fstat fsync ftruncate getdents64 linkat lseek ",
            "mkdir mkdirat newfstatat openat openat2 pread64 pwrite64 read readlinkat ",
            "readv renameat2 statx unlink unlinkat"
        ),
    },
    RightRow {
        id: "bound-executable",
        rules: &[r#"(allow process-exec (literal (param "PROVIDER_EXECUTABLE")))"#],
        linux_syscalls: "execve execveat",
    },
    RightRow {
        id: "model-gpu",
        rules: &[
            // X4 measured AGXMetalG17X on M5. The AGXMetal bundle family is
            // the narrowest rule that also starts the engine on other Apple GPUs.
            r#"(allow file-read* (regex "^/System/Library/Extensions/AGXMetal[A-Za-z0-9_]+\\.bundle(/.*)?$"))"#,
            // MetalPluginName on the paravirtual GPU. One bundle, not every extension.
            r#"(allow file-read* (subpath "/System/Library/Extensions/AppleParavirtGPUMetalIOGPUFamily.bundle"))"#,
            // 15.6.1 VZ probe: the window server holds IOGPUDeviceUserClient.
            // IOGPUFamily names that class as the device user client. The probe
            // found no AppleParavirtDeviceUserClient. One iokit-open line names
            // AGX, IOSurface, and this device client.
            r#"(allow iokit-open-user-client (iokit-user-client-class "AGXDeviceUserClient") (iokit-user-client-class "IOSurfaceRootUserClient") (iokit-user-client-class "IOGPUDeviceUserClient"))"#,
            // macOS probe X6: the only measured compiler service name.
            r#"(allow mach-lookup (global-name "com.apple.MTLCompilerService"))"#,
        ],
        linux_syscalls: "",
    },
    RightRow {
        id: "carrier-network",
        rules: &[
            "(allow network-outbound (remote ip))",
            // Carrier needs peer name resolution. Allow lookup of mDNSResponder's
            // DNS service by its exact Mach name, keeping Unix sockets denied.
            r#"(allow mach-lookup (global-name "com.apple.dnssd.service"))"#,
            "(allow network-bind (local ip))",
            "(allow network-inbound (local ip))",
        ],
        // socket itself requires a domain check in seccomp_program.
        linux_syscalls: "bind connect listen accept4 sendto recvfrom sendmsg recvmsg",
    },
];

/// Engine admission owns this row; provider resolution keeps its existing dictionary.
pub(super) static ENGINE_RIGHTS: &[RightRow] = &[
    RightRow {
        id: "engine",
        rules: &[
            r#"(allow process-exec (literal (param "ENGINE_COPY")))"#,
            r#"(allow file-read* (subpath (param "ENGINE_LIB_DIR")))"#,
            r#"(allow file-read* (literal (param "ENGINE_WEIGHT")))"#,
            r#"(allow file-read* file-write* (literal (param "ENGINE_SOCKET")))"#,
            r#"(allow network-bind (literal (param "ENGINE_SOCKET")))"#,
        ],
        linux_syscalls: "execve execveat openat2 openat read pread64 fstat newfstatat getdents64 bind listen accept accept4",
    },
];

const DID_RIGHT_IDS: &[&str] = &["storage", "bound-executable"];
const CARRIER_RIGHT_IDS: &[&str] = &["storage", "bound-executable", "carrier-network"];
const WALLET_RIGHT_IDS: &[&str] = &["storage", "bound-executable"];
const MODEL_RIGHT_IDS: &[&str] = &["storage", "bound-executable", "model-gpu"];
/// Localhost, object, and chain use the same file and exec rows. A helper's
/// extra calls live in `measured_syscalls`, not in a second storage root.
const HELPER_RIGHT_IDS: &[&str] = DID_RIGHT_IDS;

/// The caller derives this id from the Runtime's `components.json` key,
/// never from the package manifest's `name`.
///
/// macOS reads every variant: `path_allow` and `from_component_key` construct
/// them, and the Seatbelt renderer matches them. Linux reads them again when
/// it builds the filter.
#[derive(Clone, Copy, Debug)]
pub(super) enum RuntimeProviderId {
    Did,
    BundleProvider,
    Carrier,
    Wallet,
    Model,
    Localhost,
    Object,
    Chain,
    Worker,
}

impl RuntimeProviderId {
    /// Map a `components.json` key to the Runtime id. The manifest's `name` is
    /// never the input. An unknown key has no id and no grant.
    pub(super) fn from_component_key(key: &str) -> Option<Self> {
        match key {
            "did-provider" => Some(Self::Did),
            "bundle-provider" => Some(Self::BundleProvider),
            "carrier-provider" => Some(Self::Carrier),
            "wallet-provider" => Some(Self::Wallet),
            "model-provider" => Some(Self::Model),
            // These three use the path allow-list, not the single storage root.
            _ => None,
        }
    }

    /// Localhost, object, and chain. `from_component_key` stays empty for them
    /// so `spawn_confined` cannot start them on one storage root.
    pub(super) fn path_allow(key: &str) -> Option<Self> {
        match key {
            "localhost-provider" => Some(Self::Localhost),
            "object-provider" => Some(Self::Object),
            "chain-provider" => Some(Self::Chain),
            "elastos-component-worker" => Some(Self::Worker),
            _ => None,
        }
    }

    pub(super) fn rights(self) -> &'static [&'static str] {
        match self {
            Self::Worker => &[],
            Self::Did | Self::BundleProvider => DID_RIGHT_IDS,
            Self::Carrier => CARRIER_RIGHT_IDS,
            Self::Wallet => WALLET_RIGHT_IDS,
            Self::Model => MODEL_RIGHT_IDS,
            Self::Localhost | Self::Object | Self::Chain => HELPER_RIGHT_IDS,
        }
    }

    /// Calls measured for this helper and absent from its file rows.
    /// `unlinkat` and `fchmod` stay on the storage row. `chmod` and
    /// `fchmodat` are not granted: Landlock does not mediate them, so a path
    /// chmod would reach any same-user file. Mode is `fchmod` on the held
    /// descriptor, or the mode passed at create. Chain's names are its own
    /// row: reqwest 0.12.28, tokio 1.52.1, mio 1.2.0. Chain's row names
    /// `connect`, `recvfrom`, and `sendmmsg`. Those stay on the list. They are
    /// inert unless `socket` is allowed: `seccomp_program::chain_argument_rules`
    /// allows `socket` for `AF_INET` and `AF_INET6` only, and denies `AF_UNIX`
    /// and `AF_NETLINK`. `fcntl`, `clone`, `socket`, `setsockopt`, and
    /// `getsockopt` are argument-checked, so they stay off this list. Object
    /// and localhost allow only `F_GETFL` and `F_SETFD` of `FD_CLOEXEC`:
    /// `fdopendir` needs those for `remove_dir_all`.
    ///
    /// `readlink` is x86_64 glibc `realpath`: `__readlink` is syscall
    /// `readlink` (89). Landlock does not mediate it. This filter's deny is
    /// EACCES, and `realpath` treats that errno as failure. aarch64 glibc
    /// uses `readlinkat`, which the baseline already allows; the number table
    /// has no `readlink` on that arch. Localhost calls `canonicalize` on its
    /// base path and on later paths, inside the fence. Object calls it for
    /// the auth-state cache key, also inside the fence. Chain does not, and
    /// its Linux run already passed, so `readlink` stays off the chain row.
    ///
    /// `stat` and `lstat` are the x86_64 musl 1.2.5 forms of `statx` and
    /// `newfstatat`, which these three helpers already allow. On x86_64,
    /// `kstat.st_atime_sec` is `long` (the same width as `time_t`), so
    /// `fstatat` does not try `statx` first and `fstatat_kstat` issues
    /// `SYS_stat` or `SYS_lstat`. They let metadata and realpath see a path.
    /// Landlock does not mediate stat, the same as the `statx` row. aarch64
    /// musl has no `stat` or `lstat` number, so those names drop there.
    ///
    /// `set_tid_address` lets musl `__init_tp` store this thread's
    /// clear_child_tid and read its own thread id back. A refused call leaves
    /// the id wrong and joins fail. It does not name another thread.
    /// `munmap` lets musl `free` return an mmap group to the kernel. Without
    /// it a helper that stays up keeps every large allocation. The call
    /// unmaps only an address in this process. Both numbers exist on x86_64
    /// and aarch64. Model also needs musl startup; DID and Wallet keep their grants.
    pub(super) fn measured_syscalls(self) -> &'static str {
        match self {
            Self::Worker => "execve execveat exit getcwd munmap set_tid_address rseq rt_sigprocmask",
            Self::Localhost => "munmap readlink rmdir set_tid_address stat lstat",
            Self::Object => "flock getpid munmap readlink rename renameat rmdir set_tid_address stat lstat",
            Self::Chain => "connect recvfrom sendmmsg epoll_create1 epoll_ctl epoll_pwait epoll_wait eventfd2 exit munmap rseq rt_sigprocmask rename renameat set_tid_address stat lstat",
            Self::Model => "set_tid_address stat lstat",
            Self::Did | Self::BundleProvider | Self::Carrier | Self::Wallet => "",
        }
    }
}

pub(super) fn resolve(provider: RuntimeProviderId, dictionary: &[RightRow]) -> Vec<&RightRow> {
    provider
        .rights()
        .iter()
        .map(|id| {
            dictionary
                .iter()
                .find(|row| row.id == *id)
                .unwrap_or_else(|| panic!("Runtime right {id} is missing from the dictionary"))
        })
        .collect()
}

/// A v2 package without `rights` uses its Runtime-owned provider grant.
/// Tests are the only caller. Production admission reads `RIGHTS` directly.
#[cfg(test)]
pub(super) fn for_provider(provider: RuntimeProviderId) -> Vec<&'static RightRow> {
    resolve(provider, RIGHTS)
}

/// DID declares the two file rights that Carrier can request without networking.
#[cfg(test)]
pub(super) fn carrier_file_grant() -> super::rights::AdmittedRights {
    let did: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../capsules/did-provider/capsule.json"
    )))
    .unwrap();
    super::rights::check_rights_against_runtime_templates(
        RuntimeProviderId::Carrier,
        &did.authority.unwrap(),
        RIGHTS,
    )
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_common::{CapsuleManifest, APPROVED_RIGHT_IDS};

    #[test]
    fn carrier_provider_has_a_confined_rights_row() {
        // Falsifier: drop "carrier-provider" from the key match and this lookup fails.
        let provider = RuntimeProviderId::from_component_key("carrier-provider")
            .expect("carrier-provider must have a Runtime grant");
        assert_eq!(
            provider.rights(),
            ["storage", "bound-executable", "carrier-network"]
        );
        assert!(provider.measured_syscalls().is_empty());

        let admitted = super::super::rights::admit_runtime_grant(provider);
        let names = super::super::seccomp_list::declared_linux_names(provider, &admitted);
        assert!(!names.contains(&"socket"));
        #[cfg(not(elastos_unsupported_os_check))]
        {
            let profile = super::super::macos_profile::render_macos_profile(provider, &admitted);
            assert!(profile.lines().any(|line| line == "(deny network*)"));
            let files = carrier_file_grant();
            let file_profile = super::super::macos_profile::render_macos_profile(provider, &files);
            assert!(file_profile.lines().any(|line| line == "(deny network*)"));
            assert!(!file_profile.contains("(allow network"));
            assert!(!file_profile.contains("(allow mach-"));
            assert_eq!(
                profile
                    .strip_prefix(&file_profile)
                    .expect("Carrier networking must preserve the file-only profile")
                    .lines()
                    .collect::<Vec<_>>(),
                [
                    "(allow network-outbound (remote ip))",
                    r#"(allow mach-lookup (global-name "com.apple.dnssd.service"))"#,
                    "(allow network-bind (local ip))",
                    "(allow network-inbound (local ip))",
                ]
            );
        }
    }

    #[test]
    fn signed_engine_row_is_byte_equal_and_separate_from_three_provider_rows() {
        let manifest: CapsuleManifest = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../capsules/model-provider/capsule.json"
        )))
        .unwrap();
        let authority = manifest.authority.unwrap();
        assert_eq!(authority.rights.len(), 3);
        assert_eq!(authority.engine_rights.len(), 1);
        let row = ENGINE_RIGHTS.iter().find(|row| row.id == "engine").unwrap();
        assert_eq!(authority.engine_rights[0].id, row.id);
        assert_eq!(authority.engine_rights[0].rules, row.rules);
        assert_eq!(row.linux_syscalls, "execve execveat openat2 openat read pread64 fstat newfstatat getdents64 bind listen accept accept4");
        for provider in [
            RuntimeProviderId::Did,
            RuntimeProviderId::Wallet,
            RuntimeProviderId::Model,
            RuntimeProviderId::Localhost,
            RuntimeProviderId::Object,
            RuntimeProviderId::Chain,
        ] {
            assert!(!provider.rights().contains(&"engine"));
        }
    }

    #[test]
    fn manifest_ids_and_rules_equal_runtime_table() {
        let table_ids: Vec<_> = RIGHTS
            .iter()
            .chain(ENGINE_RIGHTS)
            .map(|row| row.id)
            .collect();
        for (name, provider) in [
            ("did-provider", RuntimeProviderId::Did),
            ("wallet-provider", RuntimeProviderId::Wallet),
            ("model-provider", RuntimeProviderId::Model),
        ] {
            let granted = for_provider(provider);
            let path = format!(
                "{}/../../../capsules/{name}/capsule.json",
                env!("CARGO_MANIFEST_DIR")
            );
            let json = std::fs::read_to_string(&path).unwrap();
            let manifest: CapsuleManifest = serde_json::from_str(&json).unwrap();
            let rights = &manifest.authority.unwrap().rights;
            assert_eq!(
                rights
                    .iter()
                    .map(|right| right.id.as_str())
                    .collect::<Vec<_>>(),
                provider.rights(),
                "{name} ids"
            );
            for (right, row) in rights.iter().zip(&granted) {
                assert_eq!(right.rules, row.rules, "{name}: {} rules", row.id);
            }
            let mut v2: serde_json::Value = serde_json::from_str(&json).unwrap();
            v2["authority"].as_object_mut().unwrap().remove("rights");
            let v2: CapsuleManifest = serde_json::from_value(v2).unwrap();
            assert!(v2.authority.unwrap().rights.is_empty());
            assert_eq!(
                granted.iter().map(|row| row.id).collect::<Vec<_>>(),
                provider.rights(),
                "{name} omitted rights grant"
            );
        }
        assert_eq!(APPROVED_RIGHT_IDS.as_slice(), table_ids);
    }

    #[test]
    fn new_dictionary_id_is_not_granted_by_default() {
        let mut expanded = RIGHTS.to_vec();
        expanded.push(RightRow {
            id: "future-only",
            rules: &["future rule"],
            linux_syscalls: "",
        });
        for provider in [
            RuntimeProviderId::BundleProvider,
            RuntimeProviderId::Did,
            RuntimeProviderId::Wallet,
            RuntimeProviderId::Model,
            RuntimeProviderId::Localhost,
            RuntimeProviderId::Object,
            RuntimeProviderId::Chain,
            RuntimeProviderId::Worker,
        ] {
            assert!(
                !provider.rights().contains(&"carrier-network"),
                "{provider:?}"
            );
            assert_eq!(
                resolve(provider, &expanded)
                    .iter()
                    .map(|row| row.id)
                    .collect::<Vec<_>>(),
                provider.rights(),
                "new dictionary id must require a provider grant"
            );
        }
    }

    #[test]
    fn lab_contract_ids_equal_runtime_table() {
        let lab = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../capsules/wallet-provider/tests/common/profile_generator.rs"
        ));
        let declaration = ["pub(crate) const ", "CONTRACT_RIGHTS:"].concat();
        let array_prefix = [declaration.as_str(), " [&str; "].concat();
        let declarations: Vec<_> = lab
            .lines()
            .filter(|line| line.trim_start().starts_with(declaration.as_str()))
            .collect();
        assert_eq!(
            declarations.len(),
            1,
            "expected exactly one lab CONTRACT_RIGHTS declaration"
        );
        let line = declarations[0].trim();
        let values = line
            .strip_prefix(array_prefix.as_str())
            .and_then(|line| line.split_once("] = "))
            .map(|(_, values)| values.trim_end_matches(';'))
            .expect("lab CONTRACT_RIGHTS must be one complete array declaration line");
        let ids: Vec<String> = serde_json::from_str(values)
            .expect("lab CONTRACT_RIGHTS values must be a string array");
        assert_eq!(
            ids,
            RIGHTS
                .iter()
                .map(|row| row.id.to_string())
                .collect::<Vec<_>>()
        );
    }
}
