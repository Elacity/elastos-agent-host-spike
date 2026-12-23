//! Source-bound trust columns for the loader census. Values record current checks.

use std::collections::{BTreeMap, BTreeSet};

use super::rows;
use crate::start_census_tests as source;

#[derive(Clone)]
struct TrustColumn {
    file: &'static str,
    function: &'static str,
    call: &'static str,
    class: &'static str,
    checks: &'static str,
    trust_root: &'static str,
    verified_when: &'static str,
    evidence: String,
    os_path: &'static str,
}

fn own_command_verified_when() -> &'static str {
    #[cfg(windows)]
    {
        "installed release no-follow file admission is unsupported on Windows; No trusted source configured on a source Home"
    }
    #[cfg(not(windows))]
    {
        "at-every-start"
    }
}

fn own_command_trust_root() -> &'static str {
    #[cfg(windows)]
    {
        "none"
    }
    #[cfg(not(windows))]
    {
        "release-signature"
    }
}

fn update_runtime_verified_when() -> &'static str {
    if cfg!(windows) {
        "update executable custody is unsupported on Windows"
    } else {
        "at-every-start"
    }
}

fn managed_runtime_verified_when() -> &'static str {
    #[cfg(windows)]
    {
        "managed Runtime process ownership is unsupported on Windows"
    }
    #[cfg(not(windows))]
    {
        "at-every-start"
    }
}

/// Windows refuses managed ownership before any release signature is read.
fn managed_runtime_trust_root() -> &'static str {
    #[cfg(windows)]
    {
        "none"
    }
    #[cfg(not(windows))]
    {
        "release-signature"
    }
}

// These former trust roots belong to the shell fixture, outside the live gate queue.
fn retired_shell_columns() -> [TrustColumn; 3] {
    [
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "serve_web_capsule",
            call: "spawn()",
            class: "release-component",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: "verify_installed_component_start(".into(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/serve_cmd.rs",
            function: "run_serve",
            call: "spawn()",
            class: "release-component",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: "verify_installed_component_start(".into(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/serve_cmd.rs",
            function: "shell_capsule_command",
            call: "command",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new", "(shell_path)"].concat(),
            os_path: "",
        },
    ]
}

fn columns() -> Vec<TrustColumn> {
    let mut listed = vec![
        TrustColumn {
            file: "elastos-server/src/worker_load_home.rs",
            function: "spawn",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "admitted rights+bound executable+OS confinement",
            trust_root: "release-signature or explicit source Home dev mode",
            verified_when: "at-every-start",
            evidence: "executable: &CheckedExecutable".into(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/provider_install.rs",
            function: "start_approved_provider_bundle_within",
            call: concat!("ProviderBridge::spawn", "_confined"),
            class: "n/a",
            checks: "signed bundle+closure+exact signed install grant+bound executable",
            trust_root: "publisher-did-signature+home-device-approval",
            verified_when: "at-every-start",
            evidence: "verify_approval(data_dir, &expected)".into(),
            os_path: "",
        },
        // The shared Linux loader accepts the worker's caller-pinned digest
        // as well as release-admitted providers. Record its weakest input.
        TrustColumn {
            file: "elastos-runtime/src/provider/failure_record.rs",
            function: "launch",
            call: "libc::fexecve",
            class: "n/a",
            checks: "admitted rights+bound executable+OS confinement",
            trust_root: "caller-pinned-checksum",
            verified_when: "at-every-start",
            evidence: ["libc::fexecve", "(executable_fd"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/api/gateway_home_terminal.rs",
            function: "attach_home_terminal_shell_identity",
            call: "libc::fexecve",
            class: "other",
            checks: "protected resolved path+held descriptor",
            trust_root: "OS-owned /etc/shells class",
            verified_when: "at-every-start",
            evidence: ["libc::", "fexecve("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/api/gateway_home_terminal.rs",
            function: "attach_home_terminal_shell_identity",
            call: "libc::execve",
            class: "other",
            checks: "protected resolved path+held descriptor",
            trust_root: "OS-owned /etc/shells class",
            verified_when: "at-every-start",
            evidence: ["libc::", "execve("].concat(),
            os_path: "",
        },
        // Installed-component start (slice 2): the held descriptor matched the
        // signed release digest in VerifiedExecutable::prepare.
        TrustColumn {
            file: "elastos-server/src/setup/verified_executable.rs",
            function: "attach_std",
            call: "libc::fexecve",
            class: "n/a",
            checks: "checksum",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["libc::fexecve", "(fd, argv_ptrs"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-runtime/src/provider/bridge.rs",
            function: "spawn_command",
            call: "spawn()",
            class: "other",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["prepared.configure_", "command(&mut command)"].concat(),
            os_path: "",
        },
        // The retired direct-command rows keep their launch classes and zero
        // inventory counts. Their evidence binds each wrapper to the checked
        // delegate; macOS reaches the OS tool through the child watcher.
        TrustColumn {
            file: "elastos-runtime/src/provider/bridge.rs",
            function: "spawn_confined_model_linux",
            call: "command",
            class: "other",
            checks: "admitted rights+checked directory+bound executable",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Self::spawn_model_", "checked(binary, config).await?"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-runtime/src/provider/bridge.rs",
            function: "spawn_confined_model",
            call: "command",
            class: "os-tool",
            checks: "admitted rights+checked directory+bound executable",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: [
                "Self::spawn_model_",
                "checked(binary, config).await?; child::start -> macos_start -> watch -> /usr/bin/sandbox-exec",
            ]
            .concat(),
            os_path: "/usr/bin/sandbox-exec",
        },
        TrustColumn {
            file: "elastos-runtime/src/provider/bridge.rs",
            function: "spawn_confined_model_with_engine_bundle",
            call: "command",
            class: "os-tool",
            checks: "admitted rights+checked directory+bound executable",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: "retired direct /usr/bin/sandbox-exec route".into(),
            os_path: "/usr/bin/sandbox-exec",
        },
        TrustColumn {
            file: "elastos-runtime/src/provider/bridge.rs",
            function: "spawn_with_owned_helpers",
            call: "command",
            class: "other",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::new", "(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-runtime/src/provider/bridge.rs",
            function: "spawn_with_timeouts",
            call: "command",
            class: "other",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::new", "(prepared.exec_path())"].concat(),
            os_path: "",
        },
        // S1 accepts a CheckedExecutable supplied by Home. Its digest can be
        // caller-pinned; S1 has no installed release registration yet.
        TrustColumn {
            file: "elastos-runtime/src/provider/bridge.rs",
            function: "spawn_path_allow_with",
            call: "confined start",
            class: "n/a",
            checks: "admitted rights+bound executable+OS confinement",
            trust_root: "caller-pinned-checksum",
            verified_when: "at-every-start",
            evidence: ["super::os_entry::start_", "path_allow("].concat(),
            os_path: "",
        },
        // C2 round 2 (6448d2257) moved Command::new(launcher) into
        // macos_sandbox_command. That function clears the environment and
        // runs /usr/bin/sandbox-exec. It does not check the executable bytes.
        // The caller admits the binary first. macos_command only forwards.
        TrustColumn {
            file: "elastos-runtime/src/provider/os_entry.rs",
            function: "macos_sandbox_command",
            call: "command",
            class: "n/a",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new", "(launcher)"].concat(),
            os_path: "",
        },
        // C2 round 2 (6448d2257) moved .spawn() into macos_launch.
        // macos_start checks the storage directory and builds the command.
        // This function spawns it and does not check the executable bytes.
        TrustColumn {
            file: "elastos-runtime/src/provider/os_entry.rs",
            function: "macos_launch",
            call: "spawn()",
            class: "n/a",
            checks: "checked storage+Seatbelt profile",
            trust_root: "none",
            verified_when: "never",
            evidence: [".spa", "wn()"].concat(),
            os_path: "",
        },
        // macos_start verifies spec.executable via verify_at_spawn, checks the
        // storage root, renders the admitted Seatbelt plan, and re-execs a
        // private copy pinned to a fresh hash of current_exe() on disk. This
        // checks copy integrity; it supplies no independent Runtime identity.
        TrustColumn {
            file: "elastos-runtime/src/provider/child_macos.rs",
            function: "macos_start",
            call: "command",
            class: "n/a",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new", "(&watch_binary)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-runtime/src/provider/child_macos.rs",
            function: "macos_start",
            call: "spawn()",
            class: "n/a",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: "let watch_copy = CheckedExecutable::pinned(&runtime, &pin)?".into(),
            os_path: "",
        },
        // The re-execed elastos watcher installs its own Seatbelt profile and
        // execs /usr/bin/sandbox-exec with the Seatbelt plan and verified
        // CheckedExecutable copy built by macos_start. watch itself does not
        // verify the executable bytes. The inherited engine argv binds the checked
        // child copy to the admitted profile prepared by macos_start.
        TrustColumn {
            file: "elastos-runtime/src/provider/child_macos.rs",
            function: "watch",
            call: "command",
            class: "n/a",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new(\"/usr", "/bin/sandbox-exec\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/agent_admission.rs",
            function: "verify_agent_host",
            call: "release capsule",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["verify_installed", "_release_capsule("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/api/browser_capsules.rs",
            function: "serve_browser_capsule_asset",
            call: "browser capsule admission",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature or explicit source Home dev mode",
            verified_when: "at-every-read",
            evidence: "admission.read_asset(asset_path)".into(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/api/gateway_home_runtime.rs",
            function: "ensure_home_target_package",
            call: "Home install",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "components-json-in-data-dir",
            verified_when: "at-every-start",
            evidence: ["ensure_capsule_compo", "nent_for_home_launch("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/api/gateway_home_terminal.rs",
            function: "start_home_terminal_session",
            call: "command",
            class: "other",
            checks: "admitted Runtime or OS-owned shell",
            trust_root: "release-signature or OS-owned /etc/shells class",
            verified_when: "at-every-start",
            evidence: ["attach_home_terminal_", "shell(program, &mut command)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/api/gateway_home_terminal.rs",
            function: "start_home_terminal_session",
            call: "spawn()",
            class: "other",
            checks: "admitted Runtime or OS-owned shell",
            trust_root: "release-signature or OS-owned /etc/shells class",
            verified_when: "at-every-start",
            evidence: ["attach_home_terminal_", "shell(program, &mut command)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/api/gateway_server.rs",
            function: "detect_advertisable_ips",
            call: "command",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new", "(\"hostname\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/api/viewer_gateway.rs",
            function: "viewer_content",
            call: "browser capsule admission",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature or explicit source Home dev mode",
            verified_when: "at-every-read",
            evidence: "admission.read_asset(asset_path)".into(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/api/viewer_gateway.rs",
            function: "admit_bound_content_capsule",
            call: "browser capsule admission",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature or explicit source Home dev mode",
            verified_when: "at-every-read",
            evidence: "admit_browser_capsule_folder(data_dir, &capsule)".into(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/build_cmd.rs",
            function: "cargo",
            call: "command",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new", "(\"cargo\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/build_cmd.rs",
            function: "rustc_sysroot",
            call: "command",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new", "(\"rustc\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/build_cmd/hermetic.rs",
            function: "inspect",
            call: "command",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new", "(runtime)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/build_cmd/hermetic.rs",
            function: "run_hermetic_cargo",
            call: "command",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new", "(&runtime)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/carrier.rs",
            function: "start_carrier_node_with_network",
            call: "spawn()",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: [".spa", "wn()"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/carrier_service.rs",
            function: "send_raw_blocking",
            call: "spawn()",
            class: "release-component",
            checks: "checksum",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["self.s", "pawn()?"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/carrier_service.rs",
            function: "spawn",
            call: "command",
            class: "release-component",
            checks: "checksum",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::new(prepared", ".exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/carrier_service.rs",
            function: "spawn",
            call: "spawn()",
            class: "release-component",
            checks: "checksum",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::new(prepared", ".exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/carrier_service.rs",
            function: "spawn",
            call: "release capsule",
            class: "release-component",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["verify_installed_release_", "capsule("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/init.rs",
            function: "init_component_capsule_in",
            call: "command",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new", "(\"rustc\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/chat_cmd.rs",
            function: "return_to_home_if_requested",
            call: "command",
            class: "own-binary",
            checks: super::own_command_checks(),
            trust_root: own_command_trust_root(),
            verified_when: own_command_verified_when(),
            evidence: ["Command::ne", "w(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/gateway_cmd.rs",
            function: "register_installed_ipfs_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/home_cmd.rs",
            function: "run_action",
            call: "command",
            class: "own-binary",
            checks: super::own_command_checks(),
            trust_root: own_command_trust_root(),
            verified_when: own_command_verified_when(),
            evidence: ["Command::ne", "w(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/home_cmd.rs",
            function: "run_capsule_action",
            call: "command",
            class: "own-binary",
            checks: super::own_command_checks(),
            trust_root: own_command_trust_root(),
            verified_when: own_command_verified_when(),
            evidence: ["Command::ne", "w(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/home_cmd.rs",
            function: "run_home_cli_renderer",
            call: "command",
            class: "release-component",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: "verify_installed_component_start(".into(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "get_content_registry_with_local_ipfs_backend",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "get_operator_ipfs_bridge",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "get_tunnel_bridge",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "open_browser",
            call: "command",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command:", ":new(cmd)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "open_browser",
            call: "spawn()",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command:", ":new(cmd)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/page_launch.rs",
            function: "start_and_fill",
            call: "bundle start",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "staged-cid",
            verified_when: "at-stage-and-start",
            evidence: [".start_b", "y_bundle("].concat(),
            os_path: "",
        },
        // Custody provisioning requires a signed digest before command
        // creation; the source-Home dev_mode path is refused before spawn.
        TrustColumn {
            file: "elastos-server/src/protected_content_config.rs",
            function: "provision_custody_node_with_installed_provider",
            call: "command",
            class: "release-component",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::n", "ew(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/protected_content_config.rs",
            function: "provision_custody_node_with_installed_provider",
            call: "spawn()",
            class: "release-component",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::n", "ew(prepared.exec_path())"].concat(),
            os_path: "",
        },
        // Upstream 2.0.2 moved these starts to protected_content_runtime/custody.rs.
        // Before CORE-1 S7, start_custody_provider_at_boot checked the binary
        // for spawn_custody_provider, while ProviderPlane::register did not.
        // Both custody registrations use the same start-time release gate.
        TrustColumn {
            file: "elastos-server/src/protected_content_runtime/custody.rs",
            function: "spawn_custody_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: "checked_native_provider_with_data_dir(".into(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/protected_content_runtime/custody.rs",
            function: "register_protect_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/protected_content_runtime/custody.rs",
            function: "register_protected_content_decrypt_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        // The public metadata store resolves the verified ipfs-provider for
        // its own Home and starts it from the checked, held executable.
        TrustColumn {
            file: "elastos-server/src/public_ipfs_store.rs",
            function: "launch_public_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["provider::ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/publish.rs",
            function: "run_publish_release",
            call: "command",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::n", "ew(\"bash\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/publish.rs",
            function: "run_signed_publication",
            call: "command",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::n", "ew(\"bash\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/publish.rs",
            function: "start",
            call: "command",
            class: "release-component",
            checks: "checksum",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::new", "(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/publish.rs",
            function: "start",
            call: "spawn()",
            class: "release-component",
            checks: "checksum",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["prepared.attach_tokio", "(&mut command, false)?"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/publish.rs",
            function: "validate_publish_inputs",
            call: "command",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::ne", "w(\"python3\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/run_cmd.rs",
            function: "resolve_capsule_dir",
            call: "content import",
            class: "n/a",
            checks: "CID",
            trust_root: "content-cid",
            verified_when: "at-every-start",
            evidence: ["prepare_capsule_fro", "m_content_provider("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/provider_install.rs",
            function: "begin_stored_bundle",
            call: "bundle start",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "staged-cid",
            verified_when: "at-stage-and-start",
            evidence: [".run_b", "y_bundle(data_dir, cid"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/run_cmd.rs",
            function: "run_staged_component",
            call: "staged folder start",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "staged-cid",
            verified_when: "at-stage-and-start",
            evidence: ["::run_staged", "_folder_expected("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "run_by_bundle_observed",
            call: "bundle start",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "staged-cid",
            verified_when: "at-stage-and-start",
            evidence: [".start_b", "y_bundle("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "run_signed_folder",
            call: "folder start",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "signed-capsule-folder",
            verified_when: "at-every-start",
            evidence: "FolderLaunchPolicy::RequireSigned".to_owned(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "run_admitted_wasm_folder",
            call: "folder start",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "signed-capsule-folder",
            verified_when: "at-every-start",
            evidence: "FolderLaunchPolicy::ServeWasm".to_owned(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "run_local_admitted_mode",
            call: "folder start",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "signed-capsule-folder",
            verified_when: "at-every-start",
            evidence: [".run_s", "igner("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "run_local_with_signer",
            call: "folder start",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "signed-capsule-folder",
            verified_when: "at-every-start",
            evidence: [".run_s", "igner("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "load_dev_unsigned_component",
            call: "component.load_admitted",
            class: "n/a",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["component.l", "oad_admitted"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "load_signer",
            call: "component.load_admitted",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "staged-cid",
            verified_when: "at-stage-and-start",
            evidence: ["component.l", "oad_admitted"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "load_signer",
            call: "provider.load",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "signed-capsule-folder",
            verified_when: "at-every-start",
            evidence: ["provid", "er.load"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "start_by_bundle",
            call: "component.load_admitted",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "staged-cid",
            verified_when: "at-stage-and-start",
            evidence: ["component.l", "oad_admitted"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "start_by_bundle",
            call: "component.load_admitted_sealed",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "staged-cid",
            verified_when: "at-stage-and-start",
            evidence: ["component.load_", "admitted_sealed"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "start_resident_by_bundle_observed",
            call: "component.load_admitted",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "staged-cid",
            verified_when: "at-stage-and-start",
            evidence: ["component.l", "oad_admitted"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "start_loaded",
            call: "provider.start",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "signed-capsule-folder",
            verified_when: "at-every-start",
            evidence: ["provide", "r.start"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "start_local_with_signer",
            call: "folder start",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "signed-capsule-folder",
            verified_when: "at-every-start",
            evidence: [".run_s", "igner("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "verify_capsule_signature",
            call: "release capsule",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "publisher-did-signature",
            verified_when: "at-every-start",
            evidence: ["verify_installed", "_release_capsule("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "watch_activation",
            call: "component.start_resident",
            class: "n/a",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["component.st", "art_resident"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime_control.rs",
            function: "current_process_child_pids",
            call: "command",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::", "new(\"ps\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime_control.rs",
            function: "managed_runtime_command",
            call: "command",
            class: "own-binary",
            checks: super::managed_runtime_checks(),
            trust_root: managed_runtime_trust_root(),
            verified_when: managed_runtime_verified_when(),
            evidence: ["std::process::Command::", "new(executable)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime_control.rs",
            function: "ensure_managed_runtime",
            call: "spawn()",
            class: "own-binary",
            checks: super::managed_runtime_checks(),
            trust_root: managed_runtime_trust_root(),
            verified_when: managed_runtime_verified_when(),
            evidence: ["managed_runtime_command(\n        ", "prepared.exec_path(),"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime_control.rs",
            function: "process_env_contains_runtime_kind",
            call: "command",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::", "new(\"ps\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/serve_cmd.rs",
            function: "run_serve",
            call: "content import",
            class: "n/a",
            checks: "CID",
            trust_root: "content-cid",
            verified_when: "at-every-start",
            evidence: ["prepare_capsule_fro", "m_content_provider("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/serve_cmd.rs",
            function: "load_serve_microvm",
            call: "provider.load",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "signed-capsule-folder",
            verified_when: "at-every-start",
            evidence: [".load(capsule_", "dir, manifest)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/serve_cmd.rs",
            function: "run_serve",
            call: "vm_provider.start",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "signed-capsule-folder",
            verified_when: "at-every-start",
            evidence: [".start(", "&handle)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "register_availability_provider_plane",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: "checked_native_provider_with_data_dir(".into(),
            os_path: "",
        },
        // Unix is spawn_path_allow. Windows is ProviderBridge::spawn.
        // Both re-check the CheckedExecutable's pinned release digest in
        // verify_at_spawn before the process starts. The scanner's label is
        // ProviderBridge::spawn because spawn_path_allow starts with that prefix.
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "spawn_allow_listed_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        // Chain restart calls spawn_path_allow again. The scanner's label is
        // ProviderBridge::spawn because that name is the prefix. verify_at_spawn
        // checks the pinned digest before the new process starts.
        TrustColumn {
            file: "elastos-runtime/src/provider/chain_resolver.rs",
            function: "restart_once",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "admitted rights+checked directory+bound executable",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        // spawn_path_allow calls verify_at_spawn before the chain process starts.
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "register_chain_provider_plane",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: "AdmittedProvider::admit_path(".into(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "register_ipfs_provider_plane_with_role",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: "checked_native_provider_with_data_dir(".into(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "setup_server_infrastructure_impl",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: "resolve_verified_native_provider_binary(".into(),
            os_path: "",
        },
        // start_did_provider admits the exact binary through
        // verify_installed_component_start and pins that signed digest.
        // A Home with no signed digest, including dev_mode, is refused.
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "start_did_provider",
            call: concat!("ProviderBridge::spawn", "_confined"),
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["ProviderBridge::", "spawn_confined("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "start_wallet_provider",
            call: concat!("ProviderBridge::spawn", "_confined"),
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["ProviderBridge::", "spawn_confined("].concat(),
            os_path: "",
        },
        // The local Exit helpers (provider read 2): spawn_browser_local_exit
        // re-checks the signed digest at every start and runs the checked,
        // held bytes; the command is built from that prepared executable.
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "spawn_browser_local_exit",
            call: "command",
            class: "other",
            checks: "checksum",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::n", "ew(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "spawn_browser_local_exit",
            call: "spawn()",
            class: "other",
            checks: "checksum",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::n", "ew(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup.rs",
            function: "ensure_browser_vm_image_in_context_for_platform",
            call: "component install",
            class: "n/a",
            checks: "CID+DID",
            trust_root: "release-signature or source Home dev-pinned image",
            verified_when: "at-every-start",
            evidence: "admit_installed_components(data_dir, context)?".into(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup.rs",
            function: "ensure_capsule_component_for_home_launch",
            call: "component install",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-install-only",
            evidence: ["download_", "component("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup.rs",
            function: "ensure_component_capsule_metadata",
            call: "component install",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-install-only",
            evidence: ["download_", "component("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup.rs",
            function: "prepare_selected_component_prerequisites",
            call: "component install",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-install-only",
            evidence: ["download_", "component("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup.rs",
            function: "probe_arm64_model_engine",
            call: "command",
            class: "other",
            checks: "checksum",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::n", "ew(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup.rs",
            function: "probe_arm64_model_engine",
            call: "spawn()",
            class: "other",
            checks: "checksum",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::n", "ew(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup.rs",
            function: "refresh_support",
            call: "component install",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-install-only",
            evidence: ["download_", "component("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup.rs",
            function: "run_with_data_dir",
            call: "component install",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-install-only",
            evidence: ["download_", "component("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup/browser_config.rs",
            function: "ensure_host_components",
            call: "component install",
            class: "n/a",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-install-only",
            evidence: ["download_", "component("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup/browser_config.rs",
            function: "generate_with_migration",
            call: "command",
            class: "other",
            checks: "checksum",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::n", "ew(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup/browser_config.rs",
            function: "generate_with_migration",
            call: "spawn()",
            class: "other",
            checks: "checksum",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::n", "ew(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup/browser_config.rs",
            function: "probe_native_host",
            call: "command",
            class: "other",
            checks: "checksum",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::n", "ew(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup/browser_config.rs",
            function: "probe_native_host",
            call: "spawn()",
            class: "other",
            checks: "checksum",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::n", "ew(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup/browser_linux.rs",
            function: "enable",
            call: "command",
            class: "os-tool",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new(", "\"/usr/bin/id\")"].concat(),
            os_path: "/usr/bin/id",
        },
        TrustColumn {
            file: "elastos-server/src/setup/browser_linux.rs",
            function: "run_host_command",
            call: "command",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::n", "ew(program)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup/browser_linux.rs",
            function: "run_host_command",
            call: "spawn()",
            class: "other",
            checks: "none",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::n", "ew(program)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/share_cmd.rs",
            function: "materialize_share_preview",
            call: "content import",
            class: "n/a",
            checks: "CID",
            trust_root: "content-cid",
            verified_when: "at-every-start",
            evidence: ["materialize_capsule_for_", "preview("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/site_cmd.rs",
            function: "get_site_bridge",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/site_cmd.rs",
            function: "get_tunnel_bridge",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/stage_cmd.rs",
            function: "run_staged_folder_expected",
            call: "bundle start",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "staged-cid",
            verified_when: "at-stage-and-start",
            evidence: ["runtime.run_b", "y_bundle(data_dir, &cid"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/stage_cmd.rs",
            function: "stage_bundle",
            call: "signed stage",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "publisher-did-signature",
            verified_when: "at-stage-and-start",
            evidence: ["stage_bundl", "e_observed("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/supervisor.rs",
            function: "handle_request",
            call: "launch_capsule",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["launch_", "capsule"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/supervisor.rs",
            function: "launch_capsule",
            call: "vm.start",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["admit_installed_release_", "capsule("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/update.rs",
            function: "verify_installed_binary_version",
            call: "command",
            class: "other",
            checks: "checksum",
            trust_root: own_command_trust_root(),
            verified_when: update_runtime_verified_when(),
            evidence: ["Command::new(", "prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/update.rs",
            function: "verify_installed_binary_version",
            call: "spawn()",
            class: "other",
            checks: "checksum",
            trust_root: own_command_trust_root(),
            verified_when: update_runtime_verified_when(),
            evidence: ["Command::new(", "prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/update_controller.rs",
            function: "command",
            call: "command",
            class: "other",
            checks: "checksum",
            trust_root: own_command_trust_root(),
            verified_when: update_runtime_verified_when(),
            evidence: ["Command::n", "ew(binary)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/update_controller.rs",
            function: "exec_controller",
            call: "command",
            class: "other",
            checks: "checksum",
            trust_root: own_command_trust_root(),
            verified_when: update_runtime_verified_when(),
            evidence: ["Command::new(", "prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/update_controller.rs",
            function: "restart_home_host_after_archive_repair",
            call: "command",
            class: "other",
            checks: "checksum",
            trust_root: own_command_trust_root(),
            verified_when: update_runtime_verified_when(),
            evidence: ["Command::new(", "prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/update_controller/child.rs",
            function: "spawn_inner",
            call: "spawn()",
            class: "other",
            checks: "checksum",
            trust_root: own_command_trust_root(),
            verified_when: update_runtime_verified_when(),
            evidence: ["held.attach_", "tokio(command, true)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/webspace_cmd.rs",
            function: "spawn_webspace_bridge",
            call: "ProviderBridge::spawn",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "run_cli",
            call: "release install",
            class: "n/a",
            checks: "CID+DID",
            trust_root: "release-signature",
            verified_when: "at-install-only",
            evidence: ["install_", "release("].concat(),
            os_path: "",
        },
    ];
    for (file, function) in [
        (
            "elastos-server/src/setup.rs",
            "verify_installed_component_start",
        ),
        ("elastos-server/src/setup.rs", "checked_native_snapshot"),
        ("elastos-server/src/setup.rs", "checked_host_tool"),
        ("elastos-server/src/setup.rs", "installed_component_digest"),
        ("elastos-server/src/binaries.rs", "admit_with_bin_dir"),
    ] {
        listed.push(TrustColumn {
            file,
            function,
            call: "native release start",
            class: "n/a",
            checks: "CID+DID+closure",
            trust_root: own_command_trust_root(),
            verified_when: if cfg!(windows) {
                "signed capsule launch verification is unavailable"
            } else {
                "at-every-start"
            },
            evidence: "admit_installed_native_component(".into(),
            os_path: "",
        });
    }
    for command in source::vm_host_tools::COMMANDS {
        let backend = command.function == "backend_command";
        let fixed = !command.os_path.is_empty() && !backend;
        listed.push(TrustColumn {
            file: command.file,
            function: command.function,
            call: command.label,
            class: if backend {
                "other"
            } else if fixed {
                "os-tool"
            } else {
                "release-component"
            },
            checks: if backend {
                "none"
            } else if fixed {
                "fixed OS-tool: absolute path, no search"
            } else {
                "checksum"
            },
            trust_root: if backend {
                "none"
            } else if fixed {
                "fixed-os-tool"
            } else {
                "publisher-did-signature"
            },
            verified_when: if backend {
                "never"
            } else if fixed {
                "fixed-absolute-path"
            } else {
                "at-every-start"
            },
            evidence: format!(
                "{}; {}; {}",
                command.expression,
                command.os_path,
                if backend {
                    "fixed /usr/bin/bwrap starts an unchecked vhost-device-vsock release binary"
                } else if fixed {
                    "fixed OS-tool: absolute path, no search"
                } else {
                    "signed release executable_checksum; verify_at_spawn; bound command"
                }
            ),
            os_path: if fixed { command.os_path } else { "" },
        });
    }
    listed.push(TrustColumn {
        file: "elastos-crosvm/src/provider.rs",
        function: "start",
        call: "vm.start",
        class: "n/a",
        checks: "checksum",
        trust_root: "publisher-did-signature",
        verified_when: "at-every-start",
        evidence: ".start(; signed release executable_checksum; verify_at_spawn; bound command"
            .into(),
        os_path: "",
    });
    listed.push(TrustColumn {
        file: "elastos-crosvm/src/vm.rs",
        function: "start",
        call: "spawn()",
        class: "release-component",
        checks: "checksum",
        trust_root: "publisher-did-signature",
        verified_when: "at-every-start",
        evidence: ".spawn(); signed release executable_checksum; verify_at_spawn; bound command"
            .into(),
        os_path: "",
    });
    listed.push(TrustColumn {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        function: "spawn_gated",
        call: "spawn()",
        class: "other",
        checks: "none",
        trust_root: "per-command-release-or-fixed-os-tool",
        verified_when: "before-command-spawn",
        evidence: ".spawn(); checked helper commands and fixed OS tools share the fork gate".into(),
        os_path: "",
    });
    listed.push(TrustColumn {
        file: "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        function: "run",
        call: "start_provider.start",
        class: "n/a",
        checks: "none",
        trust_root: "platform-vm-entry",
        verified_when: "platform-vm-entry",
        evidence: ".start(; Linux crosvm checked at command construction; macOS enters Virtualization.framework"
            .into(),
        os_path: "",
    });
    listed.push(TrustColumn {
        file: "elastos-vz/src/provider.rs",
        function: "start",
        call: "vm.start",
        class: "n/a",
        checks: "none",
        trust_root: "platform-vm-entry",
        verified_when: "platform-vm-entry",
        evidence: ".start(; Linux crosvm checked at command construction; macOS enters Virtualization.framework"
            .into(),
        os_path: "",
    });
    listed
}

/// The caller-side check a row relies on. The row's function spawns a program
/// path it receives as a parameter, so the row records what that function
/// checks (none), and the caller named here performs the check. `check` must
/// appear in `caller_function` in `caller_file`.
struct Handoff {
    file: &'static str,
    function: &'static str,
    call: &'static str,
    caller_file: &'static str,
    caller_function: &'static str,
    check: String,
}

// The two callers no longer start a shell. Keep their former handoffs as
// positive controls for the zero-call rows in the production census.
#[test]
fn retired_shell_handoffs_stay_absent() {
    let sources = source::production_sources();
    let columns = retired_shell_columns();
    let helper = "fn shell_capsule_command() { Command::new(shell_path); }";
    let mut fixture = BTreeMap::new();
    let mut expected = BTreeSet::new();
    for handoff in [
        Handoff {
            file: "elastos-server/src/serve_cmd.rs",
            function: "shell_capsule_command",
            call: "command",
            caller_file: "elastos-server/src/serve_cmd.rs",
            caller_function: "run_serve",
            check: ["verify_installed_", "component_start("].concat(),
        },
        Handoff {
            file: "elastos-server/src/serve_cmd.rs",
            function: "shell_capsule_command",
            call: "command",
            caller_file: "elastos-server/src/main.rs",
            caller_function: "serve_web_capsule",
            check: ["verify_installed_", "component_start("].concat(),
        },
    ] {
        let caller = (handoff.caller_file, handoff.caller_function, "spawn()");
        let command = (handoff.file, handoff.function, handoff.call);
        let column = |key| {
            columns
                .iter()
                .find(|c| (c.file, c.function, c.call) == key)
                .unwrap()
        };
        assert_eq!(column(caller).evidence, handoff.check);
        assert_eq!(column(command).class, "other");
        assert!(helper.contains(&column(command).evidence));
        expected.insert((
            handoff.caller_file.to_owned(),
            handoff.caller_function.to_owned(),
        ));
        let body = format!(
            "fn {}() {{ verify_installed_component_start(); shell_capsule_command().spawn(); }}\n",
            handoff.caller_function
        );
        assert!(body.contains(&handoff.check));
        fixture.insert(handoff.caller_file.to_owned(), body);
    }
    fixture
        .get_mut("elastos-server/src/serve_cmd.rs")
        .unwrap()
        .push_str(helper);
    assert_eq!(
        production_callers(&fixture, "shell_capsule_command"),
        expected
    );
    assert!(production_callers(&sources, "shell_capsule_command").is_empty());
    let planted = super::found(&fixture);
    assert_eq!(planted.len(), 3);
    let listed = super::retired_shell_rows();
    for ((file, function, call), count) in planted {
        assert_eq!(count, 1);
        let row = listed
            .iter()
            .find(|r| r.file == file && r.function == function && r.call == call)
            .expect("retired shell site needs a zero-call row");
        assert_eq!(
            row.count, 0,
            "retired shell site returned: {file}::{function}"
        );
    }
}

fn handoffs() -> Vec<Handoff> {
    vec![
        Handoff {
            file: "elastos-server/src/server_infra.rs",
            function: "spawn_browser_local_exit",
            call: "command",
            caller_file: "elastos-server/src/server_infra.rs",
            caller_function: "setup_server_infrastructure_impl",
            check: [
                "checked_native_provider_",
                "with_data_dir(&data_dir, &path)",
            ]
            .concat(),
        },
        Handoff {
            file: "elastos-server/src/server_infra.rs",
            function: "spawn_browser_local_exit",
            call: "spawn()",
            caller_file: "elastos-server/src/server_infra.rs",
            caller_function: "setup_server_infrastructure_impl",
            check: [
                "checked_native_provider_",
                "with_data_dir(&data_dir, &path)",
            ]
            .concat(),
        },
        Handoff {
            file: "elastos-server/src/setup.rs",
            function: "probe_arm64_model_engine",
            call: "command",
            caller_file: "elastos-server/src/setup.rs",
            caller_function: "write_cache_metadata",
            check: ["CheckedExecutable::", "pinned("].concat(),
        },
        Handoff {
            file: "elastos-server/src/setup.rs",
            function: "probe_arm64_model_engine",
            call: "spawn()",
            caller_file: "elastos-server/src/setup.rs",
            caller_function: "write_cache_metadata",
            check: ["CheckedExecutable::", "pinned("].concat(),
        },
        Handoff {
            file: "elastos-server/src/setup/browser_config.rs",
            function: "generate_with_migration",
            call: "command",
            caller_file: "elastos-server/src/setup/browser_config.rs",
            caller_function: "configure",
            check: ["checked_", "node(data, &node.unwrap())?"].concat(),
        },
        Handoff {
            file: "elastos-server/src/setup/browser_config.rs",
            function: "generate_with_migration",
            call: "spawn()",
            caller_file: "elastos-server/src/setup/browser_config.rs",
            caller_function: "configure",
            check: ["checked_", "node(data, &node.unwrap())?"].concat(),
        },
        Handoff {
            file: "elastos-server/src/setup/browser_config.rs",
            function: "probe_native_host",
            call: "command",
            caller_file: "elastos-server/src/setup/browser_config.rs",
            caller_function: "native_host_available",
            check: ["verify_installed_", "component_start("].concat(),
        },
        Handoff {
            file: "elastos-server/src/setup/browser_config.rs",
            function: "probe_native_host",
            call: "spawn()",
            caller_file: "elastos-server/src/setup/browser_config.rs",
            caller_function: "native_host_available",
            check: ["verify_installed_", "component_start("].concat(),
        },
    ]
}

/// Direct production callers for rows whose binary check can be in a caller.
/// An absent check records the value of that caller's path to the spawn.
struct CallerPath {
    row_file: &'static str,
    row_function: &'static str,
    caller_file: &'static str,
    caller_function: &'static str,
    check: Option<String>,
}

fn caller_paths() -> Vec<CallerPath> {
    let infra = "elastos-server/src/server_infra.rs";
    let host = "elastos-server/src/provider_host.rs";
    let runtime = "elastos-server/src/protected_content_runtime/custody.rs";
    vec![
        // Both direct callers of the custody spawn are custody.rs
        // registrations that check nothing themselves.
        CallerPath {
            row_file: runtime,
            row_function: "spawn_custody_provider",
            caller_file: runtime,
            caller_function: "register_custody_provider",
            check: None,
        },
        CallerPath {
            row_file: runtime,
            row_function: "spawn_custody_provider",
            caller_file: runtime,
            caller_function: "register_custody_host_provider",
            check: None,
        },
        CallerPath {
            row_file: runtime,
            row_function: "register_protect_provider",
            caller_file: infra,
            caller_function: "setup_server_infrastructure_impl",
            check: Some(
                [
                    "verify_provider_",
                    "binary(\"protected-content-protect-provider\"",
                ]
                .concat(),
            ),
        },
        CallerPath {
            row_file: runtime,
            row_function: "register_protected_content_decrypt_provider",
            caller_file: infra,
            caller_function: "setup_server_infrastructure_impl",
            check: Some(
                [
                    "verify_provider_",
                    "binary(\"protected-content-decrypt-provider\"",
                ]
                .concat(),
            ),
        },
        CallerPath {
            row_file: infra,
            row_function: "register_availability_provider_plane",
            caller_file: infra,
            caller_function: "setup_server_infrastructure_impl",
            check: Some(["verify_provider_", "binary(\"availability-provider\""].concat()),
        },
        CallerPath {
            row_file: infra,
            row_function: "register_availability_provider_plane",
            caller_file: host,
            caller_function: "register",
            check: None,
        },
        CallerPath {
            row_file: infra,
            row_function: "register_chain_provider_plane",
            caller_file: host,
            caller_function: "register",
            check: None,
        },
        CallerPath {
            row_file: infra,
            row_function: "register_ipfs_provider_plane_with_role",
            caller_file: infra,
            caller_function: "setup_server_infrastructure_impl",
            check: Some(
                [
                    "resolve_verified_native_provider_",
                    "binary(\"ipfs-provider\"",
                ]
                .concat(),
            ),
        },
        CallerPath {
            row_file: infra,
            row_function: "register_ipfs_provider_plane_with_role",
            caller_file: infra,
            caller_function: "register_ipfs_provider_plane",
            check: None,
        },
    ]
}

fn production_callers(
    sources: &BTreeMap<String, String>,
    function: &str,
) -> BTreeSet<(String, String)> {
    callers_in(sources, function, |file| {
        file.starts_with("elastos-server/src/")
    })
}

fn callers_in(
    sources: &BTreeMap<String, String>,
    function: &str,
    include_file: impl Fn(&str) -> bool,
) -> BTreeSet<(String, String)> {
    let mut found = BTreeSet::new();
    for (file, text) in sources {
        if !include_file(file) {
            continue;
        }
        let code = source::code_only(text);
        for (at, _) in code.match_indices(function) {
            let before = &code[..at];
            if before
                .as_bytes()
                .last()
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
                || before.trim_end().ends_with("fn")
                || !code[at + function.len()..].trim_start().starts_with('(')
            {
                continue;
            }
            let caller = source::enclosing_fn(&code, at);
            if !caller.is_empty() {
                found.insert((file.clone(), caller));
            }
        }
    }
    found
}

/// Names that reach the legacy launchers. Those items are `#[cfg(test)]`.
fn legacy_launcher_names() -> [&'static str; 6] {
    [
        "CapsuleIoBridge",
        "CapsuleManager",
        "ElastosRuntime",
        "RequestHandler",
        "ShellManager",
        "prepare_fetched_capsule",
    ]
}

fn assert_legacy_launchers_unreachable(sources: &BTreeMap<String, String>) {
    let mut hits = BTreeSet::new();
    for (file, text) in sources {
        let code = source::code_only(text);
        let bytes = code.as_bytes();
        for name in legacy_launcher_names() {
            for (at, _) in code.match_indices(name) {
                let ident = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
                let left = at == 0 || !ident(bytes[at - 1]);
                let end = at + name.len();
                let right = end >= bytes.len() || !ident(bytes[end]);
                if left && right {
                    hits.insert((file.clone(), name.to_string()));
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "legacy launcher reachable from production code: {hits:?}"
    );
}

fn assert_caller_paths(sources: &BTreeMap<String, String>) {
    let paths = caller_paths();
    for row in paths
        .iter()
        .map(|path| (path.row_file, path.row_function))
        .collect::<BTreeSet<_>>()
    {
        let listed: BTreeSet<_> = paths
            .iter()
            .filter(|path| (path.row_file, path.row_function) == row)
            .map(|path| {
                (
                    path.caller_file.to_string(),
                    path.caller_function.to_string(),
                )
            })
            .collect();
        assert_eq!(
            production_callers(sources, row.1),
            listed,
            "production callers changed for {}::{}",
            row.0,
            row.1
        );
        let column = columns()
            .into_iter()
            .find(|column| (column.file, column.function) == row)
            .unwrap();
        // Caller checks are inputs. Each of these spawn functions admits
        // against the release even when its caller does not check the path.
        assert_eq!(column.trust_root, "release-signature");
    }
    for path in paths.iter().filter(|path| path.check.is_some()) {
        let check = path.check.as_ref().unwrap();
        let text = &sources[path.caller_file];
        let code = source::code_only(text);
        assert!(
            text.match_indices(check.as_str())
                .any(|(at, _)| source::enclosing_fn(&code, at) == path.caller_function),
            "caller check changed in {}::{} for {}::{}",
            path.caller_file,
            path.caller_function,
            path.row_file,
            path.row_function
        );
    }
}

#[test]
fn census_checks_match_every_trust_column() {
    let mut columns = columns();
    columns.extend(retired_shell_columns());
    for row in rows().into_iter().chain(super::retired_shell_rows()) {
        let key = (row.file, row.function, row.call.as_str());
        let column = columns
            .iter()
            .find(|column| (column.file, column.function, column.call) == key)
            .expect("census row needs a trust column");
        assert_eq!(
            row.checks, column.checks,
            "census checks differ from trust column: {key:?}"
        );
        if column.class == "release-component" {
            // The Home renderer now admits its own signed folder. Like the
            // carrier capsule start, it checks the installed release closure.
            // Shell and custody starts check signed host executables.
            // VM helper executables and crosvm's spawn pin a publisher DID
            // signature. Every other release component pins the release signature.
            let (checks, trust_root) = if (column.file, column.function)
                == ("elastos-server/src/home_cmd.rs", "run_home_cli_renderer")
                || (column.file, column.function, column.call)
                    == (
                        "elastos-server/src/carrier_service.rs",
                        "spawn",
                        "release capsule",
                    ) {
                ("CID+DID+closure", "release-signature")
            } else if matches!(
                (column.file, column.function),
                ("elastos-server/src/main.rs", "serve_web_capsule")
                    | ("elastos-server/src/serve_cmd.rs", "run_serve")
                    | (
                        "elastos-server/src/protected_content_config.rs",
                        "provision_custody_node_with_installed_provider"
                    )
            ) {
                ("CID+DID", "release-signature")
            } else if column.file.starts_with("elastos-crosvm/")
                || column.file.starts_with("elastos-vz/")
            {
                ("checksum", "publisher-did-signature")
            } else {
                ("checksum", "release-signature")
            };
            assert_eq!(
                (column.checks, column.trust_root, column.verified_when),
                (checks, trust_root, "at-every-start"),
                "release component lost its signed start check: {key:?}"
            );
        }
    }
}

// Shell starts sit outside the Rust source census. This row names the
// key-free preparation exception explicitly: the isolated coordinator has
// public native inputs before signing, receives no keys and publishes no head.
// Signed publication instead uses PublicationProvider::start and its release
// signature plus executable checksum at every start.
#[test]
fn key_free_preparation_exception_has_an_explicit_census_row() {
    let row = super::row(
        "scripts/publish-release.sh",
        "ipfs_add",
        "| \"$IPFS_PROVIDER_BIN\" |",
        "key-free preparation exception: no keys, no publication",
        "none",
        "P2-8",
        1,
    );
    let script = include_str!("../../../../../scripts/publish-release.sh");
    assert_eq!(row.checks, "none");
    assert_eq!(script.matches(&row.call).count(), row.count);
    assert!(script.contains(
        "key-free preparation helper requires unsigned preparation without a signing key"
    ));
    assert!(script.contains("Key-free unsigned preparation exception"));
}

#[test]
fn trust_columns_cover_each_loader_and_bind_to_source() {
    let listed = rows();
    let columns = columns();
    let mut census = BTreeSet::new();
    for row in &listed {
        assert!(
            census.insert((row.file, row.function, row.call.as_str())),
            "duplicate census key"
        );
    }
    let mut overlay = BTreeSet::new();
    for column in &columns {
        let key = (column.file, column.function, column.call);
        assert!(overlay.insert(key), "duplicate overlay key: {key:?}");
        assert!(census.contains(&key), "overlay lacks census row: {key:?}");
        let row = listed
            .iter()
            .find(|row| (row.file, row.function, row.call.as_str()) == key)
            .unwrap();
        if row.kind == "host process" {
            assert!(
                matches!(
                    column.class,
                    "own-binary" | "release-component" | "os-tool" | "other"
                ),
                "host row lacks class: {key:?}"
            );
        } else {
            assert_eq!(column.class, "n/a", "non-host row has class: {key:?}");
        }
    }
    let missing: Vec<_> = census.difference(&overlay).collect();
    assert!(
        missing.is_empty(),
        "census rows lack trust columns: {missing:?}"
    );

    let sources = source::production_sources();
    for column in &columns {
        let text = &sources[column.file];
        let code = source::code_only(text);
        assert!(
            !column.evidence.is_empty(),
            "empty source evidence: {:?}",
            (column.file, column.function, column.call)
        );
        // This historical row keeps its former trust columns and proves that
        // the removed wrapper stays absent instead of binding a live call.
        if column.file == "elastos-runtime/src/provider/bridge.rs"
            && column.function == "spawn_confined_model_with_engine_bundle"
            && column.call == "command"
        {
            assert!(!code.contains(column.function), "retired wrapper returned");
            continue;
        }
        let expression = column.evidence.split(';').next().unwrap();
        assert!(
            text.match_indices(expression).any(|(at, _)| {
                source::enclosing_fn(&code, at) == column.function
                    && code[at..at + expression.len()]
                        .chars()
                        .any(|ch| !ch.is_whitespace())
            }),
            "changed source expression: {:?} in {}::{}",
            column.evidence,
            column.file,
            column.function
        );
        if matches!(
            column.function,
            "spawn_browser_local_exit" | "probe_arm64_model_engine" | "generate_with_migration"
        ) {
            let expression = "prepared.configure_command(&mut command)";
            assert!(
                text.match_indices(expression)
                    .any(|(at, _)| { source::enclosing_fn(&code, at) == column.function }),
                "Linux descriptor setup missing in {}::{}",
                column.file,
                column.function
            );
        }
        if column.class == "os-tool" {
            assert!(
                column.os_path.starts_with('/'),
                "OS program is relative: {}",
                column.os_path
            );
            assert!(
                column.evidence.contains(column.os_path),
                "OS path is absent from source evidence"
            );
        } else {
            assert!(column.os_path.is_empty(), "unexpected OS path");
        }
        if column.class == "own-binary" {
            // The caller takes its executable from the shared admission door.
            // The door, not the caller, owns the running image lookup.
            let key = (column.file, column.function, column.call);
            if column.function == "managed_runtime_command" {
                // Command::new moved into the helper. Admission stays in the
                // caller, and the helper runs the prepared path that caller passes.
                assert_managed_runtime_command_binding(&code, &column.evidence, key);
            } else {
                let position = |expression: &str| {
                    code.match_indices(expression)
                        .find(|(at, _)| source::enclosing_fn(&code, *at) == column.function)
                        .map(|(at, _)| at)
                        .unwrap_or_else(|| panic!("own binary lost {expression}: {key:?}"))
                };
                let admission = position("::checked_running_runtime(");
                let preparation = position("prepared = admitted.prepare()?");
                let command = position(&column.evidence);
                assert!(
                    admission < preparation && preparation < command,
                    "own binary must admit and prepare the running Runtime before command creation: {key:?}"
                );
            }
        }
    }

    // Each handoff row records caller input, and the check it names stays in
    // the named caller.
    let handoffs = handoffs();
    let mut handed = BTreeSet::new();
    for handoff in &handoffs {
        let key = (handoff.file, handoff.function, handoff.call);
        assert!(
            handed.insert((key, handoff.caller_file, handoff.caller_function)),
            "duplicate handoff caller: {key:?}"
        );
        assert!(overlay.contains(&key), "handoff lacks overlay row: {key:?}");
        let column = columns
            .iter()
            .find(|column| (column.file, column.function, column.call) == key)
            .unwrap();
        assert_eq!(
            column.class, "other",
            "handoff row no longer records caller input: {key:?}"
        );
        let text = &sources[handoff.caller_file];
        let code = source::code_only(text);
        assert!(
            text.match_indices(handoff.check.as_str())
                .any(|(at, _)| source::enclosing_fn(&code, at) == handoff.caller_function),
            "caller check moved out of {}::{} for {key:?}",
            handoff.caller_file,
            handoff.caller_function
        );
    }
    for row in handoffs
        .iter()
        .map(|handoff| (handoff.file, handoff.function, handoff.call))
        .collect::<BTreeSet<_>>()
    {
        let listed: BTreeSet<_> = handoffs
            .iter()
            .filter(|handoff| (handoff.file, handoff.function, handoff.call) == row)
            .map(|handoff| {
                (
                    handoff.caller_file.to_string(),
                    handoff.caller_function.to_string(),
                )
            })
            .collect();
        assert_eq!(
            production_callers(&sources, row.1),
            listed,
            "production callers changed for handoff {row:?}"
        );
    }

    assert_caller_paths(&sources);

    // Count each expression in the functions with several loader sites. A
    // matching expression elsewhere in the same function cannot stand in for
    // a changed site.
    for (file, function, expression, expected) in [
        (
            "elastos-server/src/main.rs",
            "open_browser",
            ["Command::", "new(cmd)"].concat(),
            1,
        ),
        (
            "elastos-server/src/main.rs",
            "open_browser",
            ["Command::", "new(\"open\")"].concat(),
            1,
        ),
        (
            "elastos-server/src/server_infra.rs",
            "apply",
            [
                "spawn_allow_listed_provider(",
                "\"localhost-provider\", helper, data_dir, config)",
            ]
            .concat(),
            1,
        ),
        (
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            ["ProviderBridge::", "spawn(&path, did_config)"].concat(),
            0,
        ),
        (
            "elastos-server/src/server_infra.rs",
            "start_did_provider",
            ["ProviderBridge::", "spawn_confined("].concat(),
            1,
        ),
        (
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            ["ProviderBridge::", "spawn(&path, block_graph_config)"].concat(),
            1,
        ),
        (
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            [
                "spawn_allow_listed_provider(\n",
                "                        \"object-provider\",\n",
                "                        &path,\n",
                "                        &data_dir,\n",
                "                        object_config,\n",
            ]
            .concat(),
            1,
        ),
        (
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            ["ProviderBridge::", "spawn(&path, webspace_config)"].concat(),
            1,
        ),
        (
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            ["ProviderBridge::", "spawn(&path, media_config)"].concat(),
            1,
        ),
        (
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            [
                "spawn_allow_listed_provider(",
                "\"chain-provider\", &path, &data_dir, chain_config)",
            ]
            .concat(),
            1,
        ),
        (
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            ["ProviderBridge::", "spawn(&path, Default::default())"].concat(),
            1,
        ),
        (
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            ["&checked_native_provider", "(&path)"].concat(),
            // Upstream 2.0.2 removed the four legacy drm, rights, key and
            // decrypt starts; decrypt and protect start in custody.rs.
            0,
        ),
        (
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            ["ProviderBridge::", "spawn(&path, exit_config)"].concat(),
            1,
        ),
        (
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            ["ProviderBridge::", "spawn(&path, wallet_config)"].concat(),
            0,
        ),
        (
            "elastos-server/src/server_infra.rs",
            "start_wallet_provider",
            ["ProviderBridge::", "spawn_confined("].concat(),
            1,
        ),
    ] {
        let text = &sources[file];
        let code = source::code_only(text);
        let found = text
            .match_indices(&expression)
            .filter(|(at, _)| source::enclosing_fn(&code, *at) == function)
            .count();
        assert_eq!(
            found, expected,
            "changed source expression count: {file}::{function} {expression}"
        );
    }
}

#[test]
fn new_unchecked_production_caller_turns_caller_path_red() {
    let mut sources = source::production_sources();
    let file = "elastos-server/src/server_infra.rs";
    sources.get_mut(file).unwrap().push_str(
        "\nfn planted_caller(registry: &std::sync::Arc<elastos_runtime::provider::ProviderRegistry>, path: &std::path::Path) { let _ = elastos_server::protected_content_runtime::register_protect_provider(registry, path); }\n",
    );
    assert!(std::panic::catch_unwind(|| assert_caller_paths(&sources)).is_err());
}

#[test]
fn legacy_launchers_have_no_production_caller() {
    assert_legacy_launchers_unreachable(&source::production_sources());
}

#[test]
fn planted_legacy_launcher_caller_turns_the_row_red() {
    let clean = source::production_sources();
    let file = "elastos-server/src/server_infra.rs";
    let plants = [
        "fn planted() { elastos_runtime::capsule::prepare_fetched_capsule(); }\n",
        "use elastos_runtime::capsule::prepare_fetched_capsule as prep;\nfn planted() { prep(); }\n",
        "fn planted() { let _f = elastos_runtime::capsule::CapsuleManager::launch_local; }\n",
        "fn planted() { let _b = elastos_runtime::bootstrap::ElastosRuntime::build; }\n",
        "static PLANTED: fn() = elastos_runtime::bootstrap::ShellManager::bootstrap;\n",
    ];
    for plant in plants {
        let mut sources = clean.clone();
        sources.get_mut(file).unwrap().push_str(plant);
        let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            assert_legacy_launchers_unreachable(&sources);
        }));
        assert!(refused.is_err(), "planted caller stayed green: {plant}");
    }
}

#[test]
fn trust_column_counts_and_chokepoint_queue() {
    let columns = columns();
    let count = |field: fn(&TrustColumn) -> &str| {
        let mut counts = BTreeMap::<&str, usize>::new();
        for column in &columns {
            *counts.entry(field(column)).or_default() += 1;
        }
        counts
    };
    let classes = count(|column| column.class);
    let roots = count(|column| column.trust_root);
    let times = count(|column| column.verified_when);
    let to_gate = columns
        .iter()
        .filter(|column| {
            matches!(column.class, "release-component" | "other")
                && matches!(column.trust_root, "none" | "components-json-in-data-dir")
        })
        .count();
    // Slice 4: nine helper constructors plus crosvm spawn and its caller
    // name signed executable pins; setup Python joins fixed OS tools.
    // The shared fork gate and two platform VM entries keep distinct roots.
    // S6's six helper command/spawn rows pin the signed executable digest,
    // re-check at spawn, and retain the held executable through process creation.
    // ARM64's actual engine execution remains host-limited to Linux ARM64.
    // Counts are the columns() list on this merged tree (main merged into
    // P2-13 S1 on 5 Dec: Unix measured; Windows keeps the Unix offsets of
    // +5 none, -5 release-signature, -5 at-every-start).
    // The fence rows stay: spawn_allow_listed_provider and restart_once are
    // class n/a, trust root release-signature, verified at-every-start, and
    // register_chain_provider_plane stays on that same pair.
    // Localhost's direct spawn left apply. The child starts through
    // spawn_allow_listed_provider, so that column is gone and the
    // components-json root count is one lower.
    // S8 drops launch_internal's compute.load and compute.start. Both calls
    // sit on cfg(test) items, and each column was class n/a, trust root none,
    // verified never. Those two columns are not in this list.
    // Ten signed-start rows (three own-command, two managed-runtime, five
    // update-runtime) are release-signature and at-every-start on Unix. On
    // Windows those ten keep trust root none and their own verified-when text,
    // so they leave never and do not join at-every-start.
    // release-signature is only that exact root. The separate root
    // "release-signature or source Home dev-pinned image" stays one row
    // and is not added into this number.
    // The three carrier-service rows are a signed installed component,
    // checked at every start, so they leave none, never, other, and to_gate.
    // Archive extraction now uses the Rust tar reader; its host-process row is gone.
    // Scaffold hints add one unchecked PATH-probe row covering rustc and rustup.
    // The sync has 110 rows, including launch_public_provider, the Rust tar
    // reader replacement, the scaffold PATH probe, and three unchecked watchers.
    // The VM census adds 21 rows (110 -> 131): five fixed OS tools and sixteen
    // unchecked helpers (three n/a and thirteen other). These add sixteen to
    // none/never and thirteen to the gate queue.
    // The PR moves five update-runtime rows out of never on both OSes. On Unix
    // they also leave none and to_gate, joining release-signature/at-every-start.
    // Windows keeps those roots at none and records unsupported custody.
    // `elastos build-capsule` adds one unchecked PATH row invoking cargo and
    // one invoking rustc for the sysroot used in path remapping.
    // Total: 131 + 2 = 133; none, never, other, and to_gate each gain two on both OSes.
    // The worker adds one caller-pinned launch row and reclassifies one signed row.
    // Terminal adds two exec rows and checks the existing command/spawn rows.
    // All four are checked at each start; the existing two leave the gate queue.
    // Resident bundle starts add one staged-cid component.load_admitted row.
    // Slice 4 pins the VM helper executables.
    // Windows moves the ten signed-start rows
    // (three own-command, two managed-runtime, five update-runtime) from
    // release-signature and at-every-start to trust root none. Only the five
    // class "other" update rows join to_gate.
    // This merge keeps the caller-pinned worker rows and the retired model row
    // beside slice 4's signed helper rows. The retired model row and slice 4's
    // fixed Python path are both os-tool, so that class is 9. The path-allow
    // row and the retired model row are at-every-start on both operating
    // systems, so that count is main's plus two.
    // CORE-1 S7 adds three native start rows. On Windows those starts
    // refuse before folder verification. Eleven manifest-only rows and
    // three unchecked provider rows now verify the release at each start.
    // CLI admission adds two signed folder starts and moves seven existing
    // rows from none/never to signed-capsule-folder/at-every-start.
    // The bridge replacement keeps its classification. The supervisor adds
    // one release-component row for carrier spawn and moves its two VM rows
    // from none/never to release-signature/at-every-start on both platforms.
    // The two VM rows stay class n/a, so the gate queue is unchanged.
    // #1819 moves PublicationProvider::start's command and spawn rows from
    // other/none/never to release-component/release-signature/at-every-start
    // on both operating systems. Length stays 139. other, none, never, and
    // to_gate each drop by two. release-component, release-signature, and
    // at-every-start each gain two.
    // Signed archive repair adds one checked Home restart command. Unix records
    // it as other / release-signature / at-every-start. Windows records other /
    // none and the update-runtime unsupported text, so it also joins to_gate.
    assert_eq!(roots.get("caller-pinned-checksum"), Some(&2));
    // managed_runtime_command now builds the command for ensure_managed_runtime.
    // The base has 141 columns after retiring shell_capsule_command and the
    // two shell starts in serve_web_capsule and run_serve. Separate zero-call
    // rows guard those sites. The four S7 additions are verify_installed_component_start,
    // checked_installed_component_start, admit_with_bin_dir and
    // restart_home_host_after_archive_repair.
    // Viewer storage admits a bound content capsule with the same closure
    // as viewer content, before the bytes are read or written.
    // CORE-3 adds the app worker. worker_load_home.rs::admit checks it
    // against the signed release before the app load is accepted.
    // CORE-1 adds checked_host_tool, the pin of a program a provider starts,
    // and installed_component_digest, the pin of the app worker.
    // Hermetic builds add two unchecked PATH commands in build_cmd/hermetic.rs.
    // inspect checks the image and run_hermetic_cargo runs Docker or Podman.
    // Both add to other, none, never, and to_gate on each platform.
    assert_eq!(columns.len(), 150);
    assert_eq!(
        roots.get("release-signature or explicit source Home dev mode"),
        Some(&4)
    );
    assert_eq!(times.get("at-every-read"), Some(&3));
    assert_eq!(roots.get("fixed-os-tool"), Some(&6));
    assert_eq!(times.get("fixed-absolute-path"), Some(&6));
    assert_eq!(classes.get("n/a"), Some(&77));
    assert_eq!(classes.get("os-tool"), Some(&9));
    assert_eq!(classes.get("other"), Some(&40));
    assert_eq!(classes.get("own-binary"), Some(&5));
    assert_eq!(classes.get("release-component"), Some(&19));
    assert_eq!(roots.get("components-json-in-data-dir"), Some(&1));
    assert_eq!(roots.get("content-cid"), Some(&3));
    assert_eq!(roots.get("publisher-did-signature"), Some(&13));
    assert_eq!(
        roots.get("publisher-did-signature+home-device-approval"),
        Some(&1)
    );
    #[cfg(not(windows))]
    {
        assert_eq!(roots.get("none"), Some(&25));
        assert_eq!(roots.get("release-signature"), Some(&69));
    }
    #[cfg(windows)]
    {
        assert_eq!(roots.get("none"), Some(&40));
        assert_eq!(roots.get("release-signature"), Some(&53));
    }
    assert_eq!(
        roots.get("release-signature or source Home dev-pinned image"),
        Some(&1)
    );
    assert_eq!(roots.get("signed-capsule-folder"), Some(&9));
    assert_eq!(roots.get("staged-cid"), Some(&9));
    assert_eq!(roots.get("OS-owned /etc/shells class"), Some(&2));
    assert_eq!(
        roots.get("release-signature or OS-owned /etc/shells class"),
        Some(&2)
    );
    assert_eq!(roots.get("running-runtime-sha256"), None);
    #[cfg(not(windows))]
    assert_eq!(times.get("at-every-start"), Some(&96));
    #[cfg(windows)]
    {
        assert_eq!(times.get("at-every-start"), Some(&80));
        assert_eq!(
            times.get("signed capsule launch verification is unavailable"),
            Some(&5)
        );
        assert_eq!(times.get(own_command_verified_when()), Some(&3));
        assert_eq!(times.get(managed_runtime_verified_when()), Some(&2));
        assert_eq!(times.get(update_runtime_verified_when()), Some(&6));
    }
    assert_eq!(times.get("at-install-only"), Some(&7));
    assert_eq!(times.get("at-stage-and-start"), Some(&10));
    assert_eq!(times.get("never"), Some(&25));
    #[cfg(not(windows))]
    assert_eq!(to_gate, 17);
    #[cfg(windows)]
    assert_eq!(to_gate, 23);
}

#[test]
fn vm_image_rows_distinguish_admitted_supervisor_launches() {
    let vm_rows: Vec<_> = rows()
        .into_iter()
        .filter(|row| row.kind.starts_with("VM capsule;") || row.kind == "MicroVM folder")
        .collect();
    assert_eq!(vm_rows.len(), 4);
    let columns = columns();
    for row in vm_rows {
        let column = columns
            .iter()
            .find(|column| {
                (column.file, column.function, column.call)
                    == (row.file, row.function, row.call.as_str())
            })
            .unwrap();
        assert_eq!(row.checks, "CID+DID+closure");
        assert_eq!(column.verified_when, "at-every-start");
        match row.file {
            "elastos-server/src/supervisor.rs" => {
                assert_eq!(column.trust_root, "release-signature")
            }
            "elastos-server/src/serve_cmd.rs" => {
                assert_eq!(column.trust_root, "signed-capsule-folder")
            }
            _ => panic!("unexpected VM path in {}", row.file),
        }
    }
}

#[test]
fn installed_component_start_callers_keep_the_signed_gate() {
    let sources = source::production_sources();
    let browser = &sources["elastos-server/src/setup/browser_config.rs"];
    let browser_code = source::code_only(browser);
    let start_gate = ["verify_installed_", "component_start("].concat();
    assert!(
        browser
            .match_indices(&start_gate)
            .all(|(at, _)| { source::enclosing_fn(&browser_code, at) != "browser_available" }),
        "browser_available remains pure; the catalogue host check owns release verification"
    );
    for (file, function) in [
        ("elastos-server/src/home_cmd.rs", "run_home_cli_renderer"),
        (
            "elastos-server/src/protected_content_config.rs",
            "provision_custody_node_with_installed_provider",
        ),
        ("elastos-server/src/publish.rs", "start"),
        (
            "elastos-server/src/setup/browser_config.rs",
            "native_host_available",
        ),
        ("elastos-server/src/carrier_service.rs", "spawn"),
    ] {
        let text = &sources[file];
        let code = source::code_only(text);
        let gate = ["verify_installed_", "component_start("].concat();
        assert!(
            text.match_indices(&gate)
                .any(|(at, _)| source::enclosing_fn(&code, at) == function),
            "installed component start lost signed gate: {file}::{function}"
        );
    }
    let custody = &sources["elastos-server/src/protected_content_config.rs"];
    let selected = "verify_installed_component_start(data_dir, \"custody-provider\", &binary)";
    assert!(
        custody.match_indices(selected).any(|(at, _)| {
            source::enclosing_fn(&source::code_only(custody), at)
                == "provision_custody_node_with_installed_provider"
        }),
        "custody start must admit the resolver's selected binary"
    );
    let guard = "prepared.signed_checksum()?;";
    for (file, function, label) in [
        (
            "elastos-server/src/protected_content_config.rs",
            "provision_custody_node_with_installed_provider",
            "custody",
        ),
        ("elastos-server/src/publish.rs", "start", "publication"),
    ] {
        let code = source::code_only(&sources[file]);
        let guard_at = code
            .match_indices(guard)
            .find(|(at, _)| source::enclosing_fn(&code, *at) == function)
            .map(|(at, _)| at)
            .unwrap_or_else(|| panic!("{label} start lost signed-digest guard"));
        let spawn_at = code
            .match_indices("let mut child = command")
            .find(|(at, _)| source::enclosing_fn(&code, *at) == function)
            .map(|(at, _)| at)
            .unwrap_or_else(|| panic!("{label} spawn moved"));
        assert!(
            guard_at < spawn_at,
            "{label} digest guard moved after spawn"
        );
    }
}

/// The native gate adds a folder decision inside existing start rows. A
/// host-only binary uses its signed external record. A capsule member uses
/// the signed folder and closure, with no catalogue or source-Home fallback.
#[test]
fn installed_native_start_uses_the_signed_row_kind() {
    let sources = source::production_sources();
    let code = source::code_only(&sources["elastos-server/src/setup.rs"]);
    for needle in [
        "is_release_capsule_member(component, &detect_platform())",
        "pins.resolve(name, false)?",
        "pins.resolve(name, true)?",
        "judge_installed_closure(",
    ] {
        assert!(
            code.match_indices(needle).any(|(at, _)| {
                source::enclosing_fn(&code, at) == "admit_installed_native_component"
            }),
            "native start lost {needle}"
        );
    }
    let gate = ["admit_installed_native_", "component("].concat();
    assert!(code.match_indices(&gate).all(|(at, _)| {
        source::enclosing_fn(&code, at) != "verify_installed_component_catalogue"
    }));
}

/// A start path that runs a component with no check, only on an owner's opt-in.
struct DevOptIn {
    file: &'static str,
    function: &'static str,
    evidence: &'static str,
    trust_root: &'static str,
    verified_when: &'static str,
    note: &'static str,
}

fn dev_opt_ins() -> Vec<DevOptIn> {
    vec![DevOptIn {
        file: "elastos-server/src/setup.rs",
        function: "verify_installed_component_start",
        evidence: "VerifiedExecutable::unchecked(path)",
        trust_root: "none",
        verified_when: "never",
        note: "dev-only explicit opt-in: source Home with config.toml dev_mode = true",
    }]
}

#[test]
fn dev_opt_in_start_is_one_honest_row_behind_the_installed_release() {
    let sources = source::production_sources();
    let rows = dev_opt_ins();
    assert_eq!(rows.len(), 1);
    for row in &rows {
        assert_eq!((row.trust_root, row.verified_when), ("none", "never"));
        assert!(row.note.starts_with("dev-only explicit opt-in"));
        let text = &sources[row.file];
        let code = source::code_only(text);
        let at = |needle: &str| {
            let found: Vec<usize> = text
                .match_indices(needle)
                .map(|(at, _)| at)
                .filter(|at| source::enclosing_fn(&code, *at) == row.function)
                .collect();
            assert_eq!(found.len(), 1, "{needle} in {}::{}", row.file, row.function);
            found[0]
        };
        // A Home with a release never reaches the opt-in; the opt-in is
        // asked before the unchecked start.
        let release = at("let Some(source) = installed_release_source(data_dir)? else {");
        let opt_in = at("if !source_home_dev_mode(data_dir) {");
        let unchecked = at(row.evidence);
        let signed = at("read_signed_release(data_dir, &runtime, &source, false, true)");
        assert!(release < opt_in && opt_in < unchecked && unchecked < signed);
    }
    // The dev door and AdmittedRuntime::prepare are the only unchecked starts.
    // prepare runs only after that door has already required dev_mode.
    let callers: Vec<_> = sources
        .iter()
        .flat_map(|(file, text)| {
            let code = source::code_only(text);
            text.match_indices("VerifiedExecutable::unchecked(")
                .map(|(at, _)| (file.clone(), source::enclosing_fn(&code, at)))
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(
        callers,
        [
            (
                "elastos-server/src/binaries.rs".to_string(),
                "prepare".to_string()
            ),
            (
                "elastos-server/src/setup.rs".to_string(),
                "verify_installed_component_start".to_string()
            )
        ]
    );
}

/// `managed_runtime_command` builds the process. `ensure_managed_runtime` still
/// admits the running binary and passes `prepared.exec_path()` as that command's
/// executable. The helper's `Command::new` runs that same parameter.
fn assert_managed_runtime_command_binding(code: &str, evidence: &str, key: (&str, &str, &str)) {
    let at = |function: &str, expression: &str| {
        code.match_indices(expression)
            .find(|(offset, _)| source::enclosing_fn(code, *offset) == function)
            .map(|(offset, _)| offset)
            .unwrap_or_else(|| panic!("own binary lost {expression} in {function}: {key:?}"))
    };
    let caller = "ensure_managed_runtime";
    let helper = "managed_runtime_command";
    let admission = at(caller, "::checked_running_runtime(");
    let preparation = at(caller, "prepared = admitted.prepare()?");
    let handoff = at(caller, "managed_runtime_command(");
    let passed = at(caller, "prepared.exec_path()");
    let command = at(helper, evidence);
    let signature = at(helper, "executable: &Path");
    assert!(
        admission < preparation && preparation < handoff && handoff < passed,
        "own binary must admit and prepare the running Runtime before command creation: {key:?}"
    );
    assert!(
        signature < command,
        "the executable parameter must be the value Command::new runs: {key:?}"
    );
    assert!(
        evidence.contains("Command::new(executable)"),
        "managed runtime command evidence must name the executable argument: {key:?}"
    );
    let call = code[handoff..].trim_start();
    let open = call
        .find('(')
        .unwrap_or_else(|| panic!("managed runtime command call missing: {key:?}"));
    let first = call[open + 1..].trim_start();
    assert!(
        first.starts_with("prepared.exec_path()"),
        "managed runtime command must exec the prepared path: {key:?}"
    );
    // Production may call the helper only from ensure_managed_runtime.
    for (offset, _) in code.match_indices("managed_runtime_command(") {
        if code[..offset].ends_with("fn ") {
            continue;
        }
        let enclosing = source::enclosing_fn(code, offset);
        assert_eq!(
            enclosing, caller,
            "managed_runtime_command must stay inside {caller}, found in {enclosing}: {key:?}"
        );
    }
}

#[test]
fn own_runtime_starts_admit_the_running_binary_before_exec() {
    let sources = source::production_sources();
    let admission_source = source::code_only(&sources["elastos-server/src/binaries.rs"]);
    for expression in [
        "RunningExecutable::current()?.sha256",
        "std::env::current_exe()?",
    ] {
        assert!(
            admission_source
                .match_indices(expression)
                .any(|(at, _)| source::enclosing_fn(&admission_source, at)
                    == "checked_running_runtime"),
            "shared running Runtime admission lost {expression}"
        );
    }
    let door = "checked_running_runtime(";
    let exec = ["Command::new(prepared", ".exec_path())"].concat();
    for (file, function) in [
        (
            "elastos-server/src/chat_cmd.rs",
            "return_to_home_if_requested",
        ),
        (
            "elastos-server/src/api/gateway_home_terminal.rs",
            "start_home_terminal_session",
        ),
        ("elastos-server/src/home_cmd.rs", "run_action"),
        ("elastos-server/src/home_cmd.rs", "run_capsule_action"),
    ] {
        let text = &sources[file];
        let code = source::code_only(text);
        let at = |needle: &str| {
            text.match_indices(needle)
                .find(|(at, _)| source::enclosing_fn(&code, *at) == function)
                .map(|(at, _)| at)
                .unwrap_or_else(|| panic!("{file}::{function} lost {needle}"))
        };
        if function == "start_home_terminal_session" {
            assert!(at(door) < at(".prepare()"));
            assert!(at(".prepare()") < at(".attach_tokio("));
            assert!(at(".attach_tokio(") < at("command.spawn()"));
        }
        assert!(
            at(door)
                < at(if function == "start_home_terminal_session" {
                    ".exec_path()"
                } else {
                    &exec
                }),
            "{file}::{function} execs before the release door"
        );
    }
    let file = "elastos-server/src/runtime_control.rs";
    let code = source::code_only(&sources[file]);
    let column = columns()
        .into_iter()
        .find(|column| {
            (column.file, column.function, column.call)
                == (file, "managed_runtime_command", "command")
        })
        .expect("managed runtime command row");
    assert_managed_runtime_command_binding(
        &code,
        &column.evidence,
        (column.file, column.function, column.call),
    );
    let at = |function: &str, needle: &str| {
        code.match_indices(needle)
            .find(|(offset, _)| source::enclosing_fn(&code, *offset) == function)
            .map(|(offset, _)| offset)
            .unwrap_or_else(|| panic!("{file}::{function} lost {needle}"))
    };
    assert!(
        at("ensure_managed_runtime", "prepared.exec_path()")
            < at("ensure_managed_runtime", ".spawn()"),
        "{file}::ensure_managed_runtime chooses the admitted executable before spawn"
    );
}

#[test]
fn vm_host_helpers_name_signed_digest_or_fixed_os_tool() {
    let columns = columns();
    for command in source::vm_host_tools::COMMANDS {
        let column = columns
            .iter()
            .find(|column| {
                (column.file, column.function, column.call)
                    == (command.file, command.function, command.label)
            })
            .unwrap();
        if command.function == "backend_command" {
            assert_eq!(
                (column.class, column.trust_root, column.verified_when),
                ("other", "none", "never")
            );
            assert!(column.evidence.contains("unchecked vhost-device-vsock"));
        } else if command.os_path.is_empty() {
            assert_eq!(
                (column.class, column.trust_root, column.verified_when),
                (
                    "release-component",
                    "publisher-did-signature",
                    "at-every-start"
                )
            );
            assert!(column.evidence.contains("verify_at_spawn"));
        } else {
            assert_eq!(
                (column.class, column.trust_root, column.verified_when),
                ("os-tool", "fixed-os-tool", "fixed-absolute-path")
            );
            assert_eq!(column.os_path, command.os_path);
        }
    }
}
