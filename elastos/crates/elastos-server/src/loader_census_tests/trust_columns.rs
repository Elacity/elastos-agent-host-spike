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

fn columns() -> Vec<TrustColumn> {
    let mut listed = vec![
        TrustColumn {
            file: "elastos-server/src/provider_install.rs",
            function: "start_approved_provider_bundle_within",
            call: concat!("ProviderBridge::spawn", "_confined"),
            class: "n/a",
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
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: "retired direct /usr/bin/sandbox-exec route".into(),
            os_path: "/usr/bin/sandbox-exec",
        },
        TrustColumn {
            file: "elastos-runtime/src/provider/bridge.rs", function: "spawn_with_owned_helpers", call: "command",
            class: "other", trust_root: "release-signature", verified_when: "at-every-start",
            evidence: ["Command::new", "(prepared.exec_path())"].concat(), os_path: "",
        },
        TrustColumn {
            file: "elastos-runtime/src/provider/bridge.rs", function: "spawn_with_timeouts", call: "command",
            class: "other", trust_root: "release-signature", verified_when: "at-every-start",
            evidence: ["Command::new", "(prepared.exec_path())"].concat(), os_path: "",
        },
        // S1 accepts a CheckedExecutable supplied by Home. Its digest can be
        // caller-pinned; S1 has no installed release registration yet.
        TrustColumn {
            file: "elastos-runtime/src/provider/bridge.rs", function: "spawn_path_allow_with", call: "confined start",
            class: "n/a", trust_root: "caller-pinned-checksum", verified_when: "at-every-start",
            evidence: ["super::os_entry::start_", "path_allow("].concat(), os_path: "",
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
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["verify_installed", "_release_capsule("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/api/gateway_home_runtime.rs",
            function: "ensure_home_target_package",
            call: "Home install",
            class: "n/a",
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
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new", "(\"hostname\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/build_cmd.rs",
            function: "cargo",
            call: "command",
            class: "other",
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
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new", "(\"rustc\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/carrier.rs",
            function: "start_carrier_node_with_network",
            call: "spawn()",
            class: "other",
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
            trust_root: "components-json-in-data-dir",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/home_cmd.rs",
            function: "run_action",
            call: "command",
            class: "own-binary",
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
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::ne", "w(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "get_content_registry_with_local_ipfs_backend",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: "components-json-in-data-dir",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "get_operator_ipfs_bridge",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: "components-json-in-data-dir",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "get_tunnel_bridge",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: "components-json-in-data-dir",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "open_browser",
            call: "command",
            class: "other",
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
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command:", ":new(cmd)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "serve_web_capsule",
            call: "spawn()",
            class: "release-component",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["find_installed_prov", "ider_binary(\"shell\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/page_launch.rs",
            function: "start_and_fill",
            call: "bundle start",
            class: "n/a",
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
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::n", "ew(prepared.exec_path())"].concat(),
            os_path: "",
        },
        // Upstream 2.0.2 moved these starts to protected_content_runtime/custody.rs.
        // Both custody registrations call spawn_custody_provider; neither
        // checks the binary itself (the boot path's caller does, through
        // start_custody_provider_at_boot; ProviderPlane::register does not).
        TrustColumn {
            file: "elastos-server/src/protected_content_runtime/custody.rs",
            function: "spawn_custody_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: "none",
            verified_when: "never",
            evidence: ["ProviderBr", "idge::spawn; verified via setup_server_infrastructure_impl through start_custody_provider_at_boot; not verified via ProviderPlane::register through register_custody_host_provider"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/protected_content_runtime/custody.rs",
            function: "register_protect_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: "components-json-in-data-dir",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/protected_content_runtime/custody.rs",
            function: "register_protected_content_decrypt_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: "components-json-in-data-dir",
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
            trust_root: "components-json-in-data-dir",
            verified_when: "at-every-start",
            evidence: ["provider::ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/publish.rs",
            function: "run_publish_release",
            call: "command",
            class: "other",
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
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::n", "ew(\"bash\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/publish.rs",
            function: "start",
            call: "command",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::ne", "w(provider)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/publish.rs",
            function: "start",
            call: "spawn()",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::ne", "w(provider)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/publish.rs",
            function: "validate_publish_inputs",
            call: "command",
            class: "other",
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
            trust_root: "staged-cid",
            verified_when: "at-stage-and-start",
            evidence: ["::run_staged", "_folder("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "run_by_bundle_observed",
            call: "bundle start",
            class: "n/a",
            trust_root: "staged-cid",
            verified_when: "at-stage-and-start",
            evidence: [".start_b", "y_bundle("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "run_local_admitted_mode",
            call: "folder start",
            class: "n/a",
            trust_root: "none",
            verified_when: "never",
            evidence: [".run_s", "igner("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "run_local_with_signer",
            call: "folder start",
            class: "n/a",
            trust_root: "none",
            verified_when: "never",
            evidence: [".run_s", "igner("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "load_dev_unsigned_component",
            call: "component.load_admitted",
            class: "n/a",
            trust_root: "none",
            verified_when: "never",
            evidence: ["component.l", "oad_admitted"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "run_signer",
            call: "component.load_admitted",
            class: "n/a",
            trust_root: "staged-cid",
            verified_when: "at-stage-and-start",
            evidence: ["component.l", "oad_admitted"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "run_signer",
            call: "provider.load",
            class: "n/a",
            trust_root: "none",
            verified_when: "never",
            evidence: ["provid", "er.load"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "start_by_bundle",
            call: "component.load_admitted",
            class: "n/a",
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
            trust_root: "none",
            verified_when: "never",
            evidence: ["provide", "r.start"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "start_local_with_signer",
            call: "folder start",
            class: "n/a",
            trust_root: "none",
            verified_when: "never",
            evidence: [".run_s", "igner("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime.rs",
            function: "verify_capsule_signature",
            call: "release capsule",
            class: "n/a",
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
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::", "new(\"ps\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime_control.rs",
            function: "ensure_managed_runtime",
            call: "command",
            class: "own-binary",
            trust_root: managed_runtime_trust_root(),
            verified_when: managed_runtime_verified_when(),
            evidence: ["Command::ne", "w(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime_control.rs",
            function: "ensure_managed_runtime",
            call: "spawn()",
            class: "own-binary",
            trust_root: managed_runtime_trust_root(),
            verified_when: managed_runtime_verified_when(),
            evidence: ["Command::ne", "w(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime_control.rs",
            function: "process_env_contains_runtime_kind",
            call: "command",
            class: "other",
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
            trust_root: "content-cid",
            verified_when: "at-every-start",
            evidence: ["prepare_capsule_fro", "m_content_provider("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/serve_cmd.rs",
            function: "run_serve",
            call: "spawn()",
            class: "release-component",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["find_installed_prov", "ider_binary(\"shell\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/serve_cmd.rs",
            function: "load_serve_microvm",
            call: "provider.load",
            class: "n/a",
            trust_root: "none",
            verified_when: "never",
            evidence: [".load(capsule_", "dir, manifest)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/serve_cmd.rs",
            function: "run_serve",
            call: "vm_provider.start",
            class: "n/a",
            trust_root: "none",
            verified_when: "never",
            evidence: [".start(", "&handle)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/serve_cmd.rs",
            function: "shell_capsule_command",
            call: "command",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new", "(shell_path)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "register_availability_provider_plane",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: "none",
            verified_when: "never",
            evidence: ["ProviderBr", "idge::spawn; verified via setup_server_infrastructure_impl; not verified via ProviderPlane::register"].concat(),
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
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "register_ipfs_provider_plane_with_role",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: "none",
            verified_when: "never",
            evidence: ["ProviderBr", "idge::spawn; verified via setup_server_infrastructure_impl; not verified via register_ipfs_provider_plane through ProviderPlane::register"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "setup_server_infrastructure_impl",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: "components-json-in-data-dir",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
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
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::n", "ew(program)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/share_cmd.rs",
            function: "run_open",
            call: "content import",
            class: "n/a",
            trust_root: "content-cid",
            verified_when: "at-every-start",
            evidence: ["prepare_capsule_fro", "m_content_provider("].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/site_cmd.rs",
            function: "get_site_bridge",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: "components-json-in-data-dir",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/site_cmd.rs",
            function: "get_tunnel_bridge",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: "components-json-in-data-dir",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/stage_cmd.rs",
            function: "run_staged_folder",
            call: "bundle start",
            class: "n/a",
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
            trust_root: "components-json-in-data-dir",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "run",
            call: "release install",
            class: "n/a",
            trust_root: "release-signature",
            verified_when: "at-install-only",
            evidence: ["install_", "release("].concat(),
            os_path: "",
        },
    ];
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

fn handoffs() -> Vec<Handoff> {
    vec![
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
        let all_checked = paths
            .iter()
            .filter(|path| (path.row_file, path.row_function) == row)
            .all(|path| path.check.is_some());
        assert_eq!(
            column.trust_root == "components-json-in-data-dir",
            all_checked,
            "weakest caller path changed for {}::{}",
            row.0,
            row.1
        );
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

fn root_covers(columns: &[TrustColumn], root: &str, functions: &[&str]) {
    let marked: BTreeSet<_> = columns
        .iter()
        .filter(|column| column.trust_root == root)
        .map(|column| column.function)
        .collect();
    let listed: BTreeSet<_> = functions.iter().copied().collect();
    assert_eq!(marked, listed, "{root}");
    assert!(
        columns
            .iter()
            .filter(|column| listed.contains(column.function))
            .all(|column| column.trust_root == root),
        "{root}"
    );
}

const CHOKEPOINT_SUM: u64 = 0xa104_9772_d4a5_7d2a;
const OWN_SUM: u64 = 0x0be0_ed79_2e20_41c2;
const UPDATE_SUM: u64 = 0x9ac0_9c89_ba70_ea85;

fn kind_of(column: &TrustColumn) -> &'static str {
    rows()
        .into_iter()
        .find(|row| {
            row.file == column.file && row.function == column.function && row.call == column.call
        })
        .map(|row| row.kind)
        .unwrap_or_else(|| panic!("{}::{} has no census row", column.file, column.function))
}

fn derived_triple(column: &TrustColumn, kind: &str) -> (&'static str, &'static str, &'static str) {
    if let Some(command) = source::vm_host_tools::COMMANDS.iter().find(|command| {
        (column.file, column.function, column.call)
            == (command.file, command.function, command.label)
    }) {
        let backend = command.function == "backend_command";
        let fixed = !command.os_path.is_empty() && !backend;
        if backend {
            return ("other", "none", "never");
        }
        if fixed {
            return ("os-tool", "fixed-os-tool", "fixed-absolute-path");
        }
        return (
            "release-component",
            "publisher-did-signature",
            "at-every-start",
        );
    }
    if column.file.contains("/update") {
        return (
            "other",
            own_command_trust_root(),
            update_runtime_verified_when(),
        );
    }
    if column.function == "ensure_managed_runtime" {
        return (
            "own-binary",
            managed_runtime_trust_root(),
            managed_runtime_verified_when(),
        );
    }
    if matches!(
        column.function,
        "return_to_home_if_requested" | "run_action" | "run_capsule_action"
    ) {
        return (
            "own-binary",
            own_command_trust_root(),
            own_command_verified_when(),
        );
    }
    if kind == "host process" {
        ("other", "release-signature", "at-every-start")
    } else {
        ("n/a", "release-signature", "at-every-start")
    }
}

fn allowed_trust(class: &str, root: &str, when: &str) -> bool {
    const CLASSES: &[&str] = &["n/a", "os-tool", "other", "own-binary", "release-component"];
    let roots = [
        "none",
        "release-signature",
        "fixed-os-tool",
        "caller-pinned-checksum",
        "components-json-in-data-dir",
        "content-cid",
        "publisher-did-signature",
        "publisher-did-signature+home-device-approval",
        "release-signature or source Home dev-pinned image",
        "staged-cid",
        "OS-owned /etc/shells class",
        "release-signature or OS-owned /etc/shells class",
        "platform-vm-entry",
        "per-command-release-or-fixed-os-tool",
        own_command_trust_root(),
        managed_runtime_trust_root(),
    ];
    let whens = [
        "never",
        "at-every-start",
        "at-install-only",
        "at-stage-and-start",
        "fixed-absolute-path",
        "before-command-spawn",
        "platform-vm-entry",
        own_command_verified_when(),
        managed_runtime_verified_when(),
        update_runtime_verified_when(),
    ];
    CLASSES.contains(&class) && roots.contains(&root) && whens.contains(&when)
}

fn assert_trust_census(columns: &[TrustColumn]) {
    let mut exceptions = Vec::new();
    for column in columns {
        let (class, root, when) = derived_triple(column, kind_of(column));
        assert!(
            allowed_trust(column.class, column.trust_root, column.verified_when),
            "trust vocabulary {} / {} / {}",
            column.class,
            column.trust_root,
            column.verified_when
        );
        if (column.class, column.trust_root, column.verified_when) != (class, root, when) {
            exceptions.push(format!(
                "{}|{}|{}|{}|{}|{}",
                column.file,
                column.function,
                column.call,
                column.class,
                column.trust_root,
                column.verified_when
            ));
        }
    }
    assert_eq!(
        super::census_checksum(&mut exceptions),
        CHOKEPOINT_SUM,
        "chokepoint queue or trust triple changed: {exceptions:?}"
    );
    let mut own = Vec::new();
    let mut update = Vec::new();
    for column in columns {
        if column.class == "own-binary" {
            own.push(format!("{}|{}", column.function, column.call));
        }
        if column.file.contains("/update") {
            update.push(format!("{}|{}", column.function, column.call));
        }
    }
    assert_eq!(super::census_checksum(&mut own), OWN_SUM, "{own:?}");
    assert_eq!(
        super::census_checksum(&mut update),
        UPDATE_SUM,
        "{update:?}"
    );
}

#[test]
fn trust_column_counts_and_chokepoint_queue() {
    let columns = columns();
    assert_trust_census(&columns);
    assert_eq!(
        columns.len(),
        rows().len(),
        "a loader column was added or dropped"
    );
    root_covers(
        &columns,
        "caller-pinned-checksum",
        &["launch", "spawn_path_allow_with"],
    );
    root_covers(
        &columns,
        "publisher-did-signature+home-device-approval",
        &["start_approved_provider_bundle_within"],
    );
    root_covers(
        &columns,
        "OS-owned /etc/shells class",
        &["attach_home_terminal_shell_identity"],
    );
    root_covers(
        &columns,
        "release-signature or OS-owned /etc/shells class",
        &["start_home_terminal_session"],
    );
    root_covers(
        &columns,
        "release-signature or source Home dev-pinned image",
        &["ensure_browser_vm_image_in_context_for_platform"],
    );
    let fixed: BTreeSet<_> = source::vm_host_tools::COMMANDS
        .iter()
        .filter(|command| !command.os_path.is_empty() && command.function != "backend_command")
        .map(|command| (command.file, command.function, command.label))
        .collect();
    let with_root = |root: &str| {
        columns
            .iter()
            .filter(|column| column.trust_root == root)
            .map(|column| (column.file, column.function, column.call))
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(with_root("fixed-os-tool"), fixed);
    assert_eq!(
        columns
            .iter()
            .filter(|column| column.verified_when == "fixed-absolute-path")
            .map(|column| (column.file, column.function, column.call))
            .collect::<BTreeSet<_>>(),
        fixed
    );
    assert!(columns
        .iter()
        .all(|column| column.trust_root != "running-runtime-sha256"));
    assert!(columns.iter().any(|column| column.class == "own-binary"));
    assert!(columns.iter().any(|column| column.file.contains("/update")));
    for column in &columns {
        let update = column.file.contains("/update");
        if !update && column.class != "own-binary" {
            continue;
        }
        let managed = column.function == "ensure_managed_runtime";
        let (class, root, when) = if update {
            (
                "other",
                own_command_trust_root(),
                update_runtime_verified_when(),
            )
        } else if managed {
            (
                "own-binary",
                managed_runtime_trust_root(),
                managed_runtime_verified_when(),
            )
        } else {
            (
                "own-binary",
                own_command_trust_root(),
                own_command_verified_when(),
            )
        };
        assert_eq!(
            (column.class, column.trust_root, column.verified_when),
            (class, root, when),
            "{}::{}",
            column.file,
            column.function
        );
    }
}

fn assert_vm_identity(listed: &[super::Row]) {
    let mut lines: Vec<_> = listed
        .iter()
        .filter(|row| row.kind.starts_with("VM capsule;"))
        .map(|row| format!("{}|{}|{}", row.file, row.function, row.call))
        .collect();
    assert_eq!(
        super::census_checksum(&mut lines),
        0xf04c_65e7_957a_c707,
        "a VM row was added, removed, or reclassified: {lines:?}"
    );
}

#[test]
fn vm_image_rows_distinguish_admitted_supervisor_launches() {
    let vm_rows: Vec<_> = rows()
        .into_iter()
        .filter(|row| row.kind.starts_with("VM capsule;"))
        .collect();
    assert_vm_identity(&rows());
    let columns = columns();
    for row in vm_rows {
        let column = columns
            .iter()
            .find(|column| {
                (column.file, column.function, column.call)
                    == (row.file, row.function, row.call.as_str())
            })
            .unwrap();
        if row.file == "elastos-server/src/supervisor.rs" {
            assert_eq!(row.checks, "CID+DID+closure");
            assert_eq!(column.trust_root, "release-signature");
            assert_eq!(column.verified_when, "at-every-start");
        } else {
            assert_eq!(column.trust_root, "none");
            assert_eq!(column.verified_when, "never");
        }
    }
}

fn column_edit_is_refused(function: &str, edit: impl FnOnce(&mut TrustColumn)) {
    let mut columns = columns();
    let column = columns
        .iter_mut()
        .find(|column| column.function == function)
        .unwrap_or_else(|| panic!("{function}"));
    edit(column);
    assert!(super::census_refuses(|| assert_trust_census(&columns)));
}

#[test]
fn moving_a_signed_loader_onto_another_chokepoint_is_refused() {
    column_edit_is_refused("spawn_command", |column| {
        column.trust_root = "none";
        column.verified_when = "never";
    });
    column_edit_is_refused("serve_web_capsule", |column| {
        column.class = "other";
    });
    column_edit_is_refused("ensure_capsule_component_for_home_launch", |column| {
        column.verified_when = "never";
    });
    column_edit_is_refused("spawn_command", |column| {
        column.trust_root = "relase-signature";
    });
}

#[test]
fn adding_or_removing_a_queued_loader_is_refused() {
    let mut removed = columns();
    removed.retain(|column| !(column.function == "open_browser" && column.call == "command"));
    assert!(super::census_refuses(|| assert_trust_census(&removed)));
    let mut added = columns();
    added.push(TrustColumn {
        file: "plant.rs",
        function: "planted_loader",
        call: "command",
        class: "other",
        trust_root: "none",
        verified_when: "never",
        evidence: String::new(),
        os_path: "",
    });
    assert!(super::census_refuses(|| assert_trust_census(&added)));
}

#[test]
fn reclassifying_a_vm_row_or_adding_one_is_refused() {
    let mut listed = rows();
    for row in listed
        .iter_mut()
        .filter(|row| row.kind.starts_with("VM capsule;"))
    {
        row.kind = "host process";
    }
    assert!(super::census_refuses(|| assert_vm_identity(&listed)));
    let mut listed = rows();
    listed
        .iter_mut()
        .find(|row| row.function == "spawn_command")
        .unwrap()
        .kind = "VM capsule; planted";
    assert!(super::census_refuses(|| assert_vm_identity(&listed)));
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
        ("elastos-server/src/main.rs", "serve_web_capsule"),
        (
            "elastos-server/src/protected_content_config.rs",
            "provision_custody_node_with_installed_provider",
        ),
        ("elastos-server/src/serve_cmd.rs", "run_serve"),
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
    let custody_code = source::code_only(custody);
    let guard = "prepared.signed_checksum()?;";
    let guard_at = custody_code
        .find(guard)
        .expect("custody start lost signed-digest guard");
    assert_eq!(
        source::enclosing_fn(&custody_code, guard_at),
        "provision_custody_node_with_installed_provider"
    );
    let spawn_at = custody_code
        .find("let mut child = command")
        .expect("custody spawn moved");
    assert!(
        guard_at < spawn_at,
        "custody digest guard moved after spawn"
    );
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
        (
            "elastos-server/src/runtime_control.rs",
            "ensure_managed_runtime",
        ),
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
