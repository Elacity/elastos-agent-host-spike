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
    vec![
        TrustColumn {
            file: "elastos-server/src/fixed_tools.rs",
            function: "command",
            call: "command",
            class: "os-tool",
            trust_root: "OS installation",
            verified_when: "fixed-path-at-start",
            evidence: "Command::new(path); owner: OS installation; caller-owned fixed candidate lists start with / before construction".into(),
            os_path: "/",
        },
        TrustColumn {
            file: "elastos-server/src/provider_install.rs",
            function: "start_approved_provider_bundle",
            call: concat!("ProviderBridge::spawn", "_confined"),
            class: "n/a",
            trust_root: "publisher-did-signature+home-device-approval",
            verified_when: "at-every-start",
            evidence: "verify_approval(data_dir, &expected)".into(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-runtime/src/provider/failure_record.rs",
            function: "launch",
            call: "libc::fexecve",
            class: "n/a",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["libc::fexecve", "(executable_fd"].concat(),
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
        TrustColumn {
            file: "elastos-runtime/src/provider/bridge.rs",
            function: "spawn_confined_model_linux",
            call: "command",
            class: "other",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::new", "(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-runtime/src/provider/bridge.rs",
            function: "spawn_confined_model_with_engine_bundle",
            call: "command",
            class: "os-tool",
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::new(\"/usr", "/bin/sandbox-exec\")"].concat(),
            os_path: "/usr/bin/sandbox-exec",
        },
        TrustColumn {
            file: "elastos-runtime/src/provider/bridge.rs",
            function: "spawn_with_owned_helpers",
            call: "command",
            class: "other",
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
            trust_root: "release-signature",
            verified_when: "at-every-start",
            evidence: ["Command::new", "(prepared.exec_path())"].concat(),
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
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new(&com", "mand_spec.program)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/api/gateway_home_terminal.rs",
            function: "start_home_terminal_session",
            call: "spawn()",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new(&com", "mand_spec.program)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/api/gateway_server.rs",
            function: "detect_advertisable_ips",
            call: "command",
            class: "os-tool",
            trust_root: "OS installation",
            verified_when: "fixed-path-at-start",
            evidence: "fixed_tools::command(&[\"/usr/bin/hostname\", \"/bin/hostname\"]); owner: OS installation; fixed system tool; network discovery; /usr/bin/hostname".into(),
            os_path: "/usr/bin/hostname",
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
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["self.s", "pawn()?"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/carrier_service.rs",
            function: "spawn",
            call: "command",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new(&s", "elf.binary_path)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/carrier_service.rs",
            function: "spawn",
            call: "spawn()",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new(&s", "elf.binary_path)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/init.rs",
            function: "init_component_capsule_in",
            call: "command",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new", "(\"rustc\")"].concat() + "; development tool, owner-selected, outside product-loader acceptance; owner: developer/publisher; rustc and rustup; gate: explicit init --bus2 scaffold command",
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
            class: "os-tool",
            trust_root: "OS installation",
            verified_when: "fixed-path-at-start",
            evidence: "fixed_tools::command(&[cmd]); owner: OS installation; fixed system tool; browser opening; Linux /usr/bin/wslview or /usr/bin/xdg-open; macOS /usr/bin/open; Windows refuses; /usr/bin/open".into(),
            os_path: "/usr/bin/open",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "open_browser",
            call: "spawn()",
            class: "os-tool",
            trust_root: "OS installation",
            verified_when: "fixed-path-at-start",
            evidence: "fixed_tools::command(&[cmd]); owner: OS installation; fixed system tool; browser opening; Linux /usr/bin/wslview or /usr/bin/xdg-open; macOS /usr/bin/open; Windows refuses; /usr/bin/open".into(),
            os_path: "/usr/bin/open",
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
        TrustColumn {
            file: "elastos-server/src/protected_content_runtime.rs",
            function: "register_inactive_custody_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: "none",
            verified_when: "never",
            evidence: ["ProviderBr", "idge::spawn; verified via setup_server_infrastructure_impl; not verified via ProviderPlane::register"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/protected_content_runtime.rs",
            function: "register_protect_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: "components-json-in-data-dir",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/protected_content_runtime.rs",
            function: "register_protected_content_decrypt_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: "components-json-in-data-dir",
            verified_when: "at-every-start",
            evidence: ["ProviderBr", "idge::spawn"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/publish.rs",
            function: "run_publish_release",
            call: "command",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::n", "ew(\"bash\")"].concat() + "; development tool, owner-selected, outside product-loader acceptance; owner: developer/publisher; bash; gate: publish-release --prepare-only after input validation",
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/publish.rs",
            function: "run_signed_publication",
            call: "command",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::n", "ew(\"bash\")"].concat() + "; development tool, owner-selected, outside product-loader acceptance; owner: developer/publisher; bash; gate: publish-release --signed-publication after validation",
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
            evidence: ["Command::ne", "w(\"python3\")"].concat() + "; development tool, owner-selected, outside product-loader acceptance; owner: developer/publisher; python3; gate: publish-release with --platform-input validation",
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
            class: "os-tool",
            trust_root: "OS installation",
            verified_when: "fixed-path-at-start",
            evidence: "fixed_tools::command(&[\"/bin/ps\"]); owner: OS installation; fixed system tool; process ownership probe; /bin/ps".into(),
            os_path: "/bin/ps",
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
            class: "os-tool",
            trust_root: "OS installation",
            verified_when: "fixed-path-at-start",
            evidence: "fixed_tools::command(&[\"/bin/ps\"]); owner: OS installation; fixed system tool; process ownership probe; /bin/ps".into(),
            os_path: "/bin/ps",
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
            function: "load_microvm_capsule",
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
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "spawn_browser_local_exit",
            call: "command",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::", "new(path)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "spawn_browser_local_exit",
            call: "spawn()",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::", "new(path)"].concat(),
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
            function: "extract_from_tarball",
            call: "command",
            class: "os-tool",
            trust_root: "OS installation",
            verified_when: "fixed-path-at-start",
            evidence: "fixed_tools::command(&[\"/usr/bin/tar\", \"/bin/tar\"]); owner: OS installation; fixed system tool; component archive extraction; /usr/bin/tar".into(),
            os_path: "/usr/bin/tar",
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
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::", "new(path)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup.rs",
            function: "probe_arm64_model_engine",
            call: "spawn()",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::", "new(path)"].concat(),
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
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::", "new(node)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/setup/browser_config.rs",
            function: "generate_with_migration",
            call: "spawn()",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::", "new(node)"].concat(),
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
            function: "home_user",
            call: "command",
            class: "os-tool",
            trust_root: "OS installation",
            verified_when: "fixed-path-at-start",
            evidence: "fixed_tools::command(&[\"/usr/bin/id\", \"/bin/id\"]); owner: OS installation; fixed system tool; Browser setup user probe; /usr/bin/id".into(),
            os_path: "/usr/bin/id",
        },
        TrustColumn {
            file: "elastos-server/src/setup/browser_linux.rs",
            function: "run_host_command",
            call: "command",
            class: "os-tool",
            trust_root: "OS installation",
            verified_when: "fixed-path-at-start",
            evidence: "fixed_tools::command(&[program]); owner: OS installation; fixed system tool; Browser setup; /usr/bin/python3 or /usr/bin/sudo only; /usr/bin/python3".into(),
            os_path: "/usr/bin/python3",
        },
        TrustColumn {
            file: "elastos-server/src/setup/browser_linux.rs",
            function: "run_host_command",
            call: "spawn()",
            class: "os-tool",
            trust_root: "OS installation",
            verified_when: "fixed-path-at-start",
            evidence: "fixed_tools::command(&[program]); owner: OS installation; fixed system tool; Browser setup; /usr/bin/python3 or /usr/bin/sudo only; /usr/bin/python3".into(),
            os_path: "/usr/bin/python3",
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
            trust_root: "none",
            verified_when: "never",
            evidence: ["launch_", "capsule"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/supervisor.rs",
            function: "launch_capsule",
            call: "vm.start",
            class: "n/a",
            trust_root: "none",
            verified_when: "never",
            evidence: ["vm.s", "tart"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/update.rs",
            function: "verify_installed_binary_version",
            call: "command",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::ne", "w(bin_path)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/update.rs",
            function: "verify_installed_binary_version",
            call: "spawn()",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::ne", "w(bin_path)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/update_controller.rs",
            function: "command",
            call: "command",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::n", "ew(binary)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/update_controller.rs",
            function: "exec_controller",
            call: "command",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new", "(controller)"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/update_controller/child.rs",
            function: "spawn",
            call: "spawn()",
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["command", ".spawn()"].concat(),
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
    ]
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
            check: ["verify_provider_", "binary(\"browser-local-exit\""].concat(),
        },
        Handoff {
            file: "elastos-server/src/server_infra.rs",
            function: "spawn_browser_local_exit",
            call: "spawn()",
            caller_file: "elastos-server/src/server_infra.rs",
            caller_function: "setup_server_infrastructure_impl",
            check: ["verify_provider_", "binary(\"browser-local-exit\""].concat(),
        },
        Handoff {
            file: "elastos-server/src/setup.rs",
            function: "probe_arm64_model_engine",
            call: "command",
            caller_file: "elastos-server/src/setup.rs",
            caller_function: "write_cache_metadata",
            check: ["local_model_engine_", "receipt_args("].concat(),
        },
        Handoff {
            file: "elastos-server/src/setup.rs",
            function: "probe_arm64_model_engine",
            call: "spawn()",
            caller_file: "elastos-server/src/setup.rs",
            caller_function: "write_cache_metadata",
            check: ["local_model_engine_", "receipt_args("].concat(),
        },
        Handoff {
            file: "elastos-server/src/setup/browser_config.rs",
            function: "generate_with_migration",
            call: "command",
            caller_file: "elastos-server/src/setup/browser_config.rs",
            caller_function: "configure",
            check: ["host_program(data, ", "\"node\")"].concat(),
        },
        Handoff {
            file: "elastos-server/src/setup/browser_config.rs",
            function: "generate_with_migration",
            call: "spawn()",
            caller_file: "elastos-server/src/setup/browser_config.rs",
            caller_function: "configure",
            check: ["host_program(data, ", "\"node\")"].concat(),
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
    let runtime = "elastos-server/src/protected_content_runtime.rs";
    vec![
        CallerPath {
            row_file: runtime,
            row_function: "register_inactive_custody_provider",
            caller_file: infra,
            caller_function: "setup_server_infrastructure_impl",
            check: Some(["verify_provider_", "binary(\"custody-provider\""].concat()),
        },
        CallerPath {
            row_file: runtime,
            row_function: "register_inactive_custody_provider",
            caller_file: host,
            caller_function: "register",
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
            let origin = ["current", "_exe("].concat();
            assert!(
                text.match_indices(origin.as_str())
                    .any(|(at, _)| source::enclosing_fn(&code, at) == column.function),
                "own binary path is no longer current_exe: {key:?}",
                key = (column.file, column.function, column.call)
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
            ["fixed_tools::", "command(&[cmd])"].concat(),
            1,
        ),
        (
            "elastos-server/src/main.rs",
            "open_browser",
            ["fixed_tools::", "command(&[\"/usr/bin/open\"])"].concat(),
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
            4,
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
                && !column
                    .evidence
                    .contains("outside product-loader acceptance")
        })
        .count();
    // Counts are the columns() list on this merged tree.
    // The fence rows stay: spawn_allow_listed_provider and restart_once are
    // class n/a, trust root release-signature, verified at-every-start, and
    // register_chain_provider_plane stays on that same pair.
    // Localhost's direct spawn left apply. The child starts through
    // spawn_allow_listed_provider, so that column is gone and the
    // components-json root count is one lower.
    // S8 drops launch_internal's compute.load and compute.start. Both calls
    // sit on cfg(test) items, and each column was class n/a, trust root none,
    // verified never. Those two columns are not in this list.
    // Five signed-start rows (three own-command, two managed-runtime) are
    // release-signature and at-every-start on Unix. On Windows those five
    // keep trust root none and their own verified-when text, so they leave
    // never and do not join at-every-start.
    // release-signature is only that exact root. The separate root
    // "release-signature or source Home dev-pinned image" stays one row
    // and is not added into this number.
    println!("loader trust rows={} classes={classes:?} roots={roots:?} verified_when={times:?} to_gate={to_gate}", columns.len());
    // Scaffold hints add one unchecked owner-selected PATH-probe row covering
    // rustc and rustup. The shared fixed-tool constructor adds one row to the
    // ten OS-tool rows, and start_approved_provider_bundle adds one n/a row.
    // Four owner-selected development rows are outside product-loader acceptance.
    assert_eq!(columns.len(), 108);
    assert_eq!(classes.get("n/a"), Some(&57));
    assert_eq!(classes.get("os-tool"), Some(&11));
    assert_eq!(classes.get("other"), Some(&30));
    assert_eq!(classes.get("own-binary"), Some(&5));
    assert_eq!(classes.get("release-component"), Some(&5));
    assert_eq!(roots.get("components-json-in-data-dir"), Some(&11));
    assert_eq!(roots.get("content-cid"), Some(&3));
    assert_eq!(roots.get("publisher-did-signature"), Some(&2));
    assert_eq!(
        roots.get("publisher-did-signature+home-device-approval"),
        Some(&1)
    );
    #[cfg(not(windows))]
    {
        assert_eq!(roots.get("none"), Some(&40));
        assert_eq!(roots.get("release-signature"), Some(&32));
    }
    #[cfg(windows)]
    {
        assert_eq!(roots.get("none"), Some(&45));
        assert_eq!(roots.get("release-signature"), Some(&27));
    }
    assert_eq!(
        roots.get("release-signature or source Home dev-pinned image"),
        Some(&1)
    );
    assert_eq!(roots.get("staged-cid"), Some(&8));
    #[cfg(not(windows))]
    assert_eq!(times.get("at-every-start"), Some(&42));
    #[cfg(windows)]
    {
        assert_eq!(times.get("at-every-start"), Some(&37));
        assert_eq!(times.get(own_command_verified_when()), Some(&3));
        assert_eq!(times.get(managed_runtime_verified_when()), Some(&2));
    }
    assert_eq!(times.get("at-install-only"), Some(&7));
    assert_eq!(times.get("at-stage-and-start"), Some(&9));
    assert_eq!(times.get("never"), Some(&40));
    assert_eq!(roots.get("OS installation"), Some(&10));
    assert_eq!(times.get("fixed-path-at-start"), Some(&10));
    assert_eq!(to_gate, 20);
}

#[test]
fn slice_4b_vm_image_rows_are_still_unchecked_at_load() {
    let vm_rows: Vec<_> = rows()
        .into_iter()
        .filter(|row| row.kind == "VM capsule; image check pending 4b-2")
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
        assert_eq!(column.trust_root, "none");
        assert_eq!(column.verified_when, "never");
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
    let door = "checked_running_runtime(";
    let exec = ["Command::new(prepared", ".exec_path())"].concat();
    for (file, function) in [
        (
            "elastos-server/src/chat_cmd.rs",
            "return_to_home_if_requested",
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
        assert!(
            at(door) < at(&exec),
            "{file}::{function} execs before the release door"
        );
    }
}

/// Supplement to the server/runtime command rows: host adapters and operator
/// scripts have their own launch boundaries. These entries keep their gaps
/// visible rather than carrying a server fixed-path result across that boundary.
#[test]
fn host_and_operator_tool_dispositions_bind_to_source() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let dev = "development tool, owner-selected, outside product-loader acceptance";
    let rows = [
        ("elastos/crates/elastos-server/src/init.rs", "init_component_capsule_in", "rustc", dev, "developer; explicit init --bus2 command; rustc and rustup from owner PATH"),
        ("elastos/crates/elastos-server/src/publish.rs", "run_publish_release", "bash", dev, "publisher; explicit publish-release --prepare-only; script tools cargo/git/node remain owner-selected"),
        ("elastos/crates/elastos-server/src/publish.rs", "run_signed_publication", "bash", dev, "publisher; explicit publish-release --signed-publication; script tools remain owner-selected"),
        ("elastos/crates/elastos-server/src/publish.rs", "validate_publish_inputs", "python3", dev, "publisher; explicit publish-release --platform-input validation"),
        ("elastos/crates/elastos-server/src/setup/browser_config.rs", "generate_with_migration", "Command::new(node)", "open", "Browser setup owner; installed bin/node is caller-selected; signed generator/interpreter closure needs review"),
        ("elastos/crates/elastos-tls/src/lib.rs", "detect_ips", "Command::new(\"hostname\")", "open", "TLS owner; hostname from PATH; TLS crate sits outside the server/runtime census closure"),
        ("elastos/crates/elastos-crosvm/src/rootfs.rs", "get_or_create_data_disk", "Command::new(\"mkfs.ext4\")", "open", "crosvm adapter owner; mkfs.ext4 from PATH; target filesystem tool locations need adapter review"),
        ("elastos/crates/elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs", "verify_virtualization_entitlement", "Command::new(\"/usr/bin/codesign\")", "fixed system tool", "macOS owns /usr/bin/codesign; both signature and entitlement probes"),
        ("elastos/crates/elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs", "clone_or_copy_writable_rootfs", "Command::new(\"/bin/cp\")", "fixed system tool", "macOS owns /bin/cp; rootfs copy"),
        ("elastos/crates/elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs", "shutdown_signal_sender_comm", "Command::new(\"ps\")", "open", "VZ adapter owner; ps from PATH; adapter process ownership needs target review"),
        ("elastos/crates/elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs", "find_debugfs_bin", "\"/usr/sbin/debugfs\"", "open", "VZ adapter owner; fixed candidates include /opt/homebrew/opt/e2fsprogs/sbin/debugfs, /usr/local/opt/e2fsprogs/sbin/debugfs, /usr/sbin/debugfs, /sbin/debugfs; owner-selected override needs review"),
        ("scripts/browser-vm-linux-network.py", "run", "subprocess.run((program, *args[1:])", "fixed system tool", "Linux OS owns ip, iptables, ip6tables, modprobe, sysctl, setfacl, getfacl, systemctl, udevadm; search /usr/sbin, /usr/bin, /sbin, /bin in that order; absence refuses before spawn"),
        ("scripts/browser-vm-local-crosvm-launcher.mjs", "runSync", "runSync(\"cp\"", "open", "Linux adapter owner; cp from PATH; rootfs lifecycle belongs to adapter review"),
        ("scripts/browser-vm-local-crosvm-launcher.mjs", "ports", "spawnSync(\"ss\"", "open", "Linux adapter owner; ss from PATH; listener ownership needs target review"),
        ("scripts/browser-vm-prepare-rootfs-pool.mjs", "copy", "spawn(\"cp\"", "open", "Linux adapter owner; cp from PATH; pool lifecycle needs target review"),
        ("scripts/browser-python.mjs", "browserPythonCommand", "return { command, args:", "open", "Browser adapter owner; python and configured interpreter use PATH or an owner path; release interpreter closure needs review"),
        ("scripts/publish-release.sh", "prepare", "cargo", dev, "publisher; explicit publish-release --prepare-only invokes this script; cargo, git, node, python3, bash and archive tools remain owner-selected"),
        ("scripts/release-publish.sh", "publish", "python3", dev, "publisher; explicit scripts/release-publish.sh operator invocation; host command selection belongs to the release operator"),
        ("scripts/dev/sign-elastos-vz/sign.sh", "sign", "/usr/bin/codesign", dev, "developer; explicit scripts/dev/sign-elastos-vz/sign.sh invocation; OS codesign path stays fixed and developer chooses the ad-hoc signing input"),
        ("elastos/crates/elastos-crosvm/src/vm.rs", "start", "Command::new(crosvm_bin)", "open", "crosvm adapter owner; configured VM executable can be a name; executable admission and system-tool ownership need adapter review"),
        ("elastos/crates/elastos-crosvm/src/vm.rs", "stop", "Command::new(crosvm)", "open", "crosvm adapter owner; control command defaults to crosvm through PATH; it needs the same ownership decision as VM start"),
        ("scripts/browser-vm-remote-vz-launcher.mjs", "runSsh and tracked SSH starts", "spawnSync(sshBin", "open", "remote VZ adapter owner; configured SSH client defaults to ssh resolved through PATH; fixed OS client versus owner-selected staging client needs a decision"),
    ];
    assert_eq!(rows.len(), 22);
    let mut keys = BTreeSet::new();
    for (file, site, expression, disposition, ownership) in rows {
        assert!(keys.insert((file, site)));
        assert!([dev, "open", "fixed system tool"].contains(&disposition));
        assert!(!ownership.is_empty());
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        assert!(text.contains(expression), "tool site moved: {file}::{site}");
        if file.ends_with(".rs") {
            let code = source::code_only(&text);
            assert!(
                text.match_indices(expression)
                    .any(|(at, _)| source::enclosing_fn(&code, at) == site),
                "tool owner moved: {file}::{site}"
            );
        }
    }
}

#[test]
fn named_server_tools_have_an_explicit_disposition() {
    let sources = source::production_sources();
    let columns = columns();
    let needle = ["Command::", "new("].concat();
    let mut named = 0;
    for (file, text) in &sources {
        let code = source::code_only(text);
        for (at, _) in text.match_indices(&needle) {
            if !code[at..].starts_with(&needle) {
                continue;
            }
            let argument = text[at + needle.len()..].trim_start();
            if !argument.starts_with('"') {
                continue;
            }
            let program = argument[1..].split('"').next().unwrap();
            let function = source::enclosing_fn(&code, at);
            let column = columns
                .iter()
                .find(|row| row.file == file && row.function == function && row.call == "command")
                .unwrap();
            assert!(
                column.class == "os-tool"
                    || column.evidence.contains(
                        "development tool, owner-selected, outside product-loader acceptance"
                    ),
                "unclassified named tool: {file}::{function}"
            );
            assert!(
                column.evidence.contains(program),
                "unlisted program: {file}::{function}::{program}"
            );
            if column.class == "os-tool" {
                assert!(program.starts_with('/'));
            }
            named += 1;
        }
    }
    assert_eq!(named, 6);
}

#[test]
fn fixed_tool_location_lists_stay_bound_to_their_owners() {
    let sources = source::production_sources();
    assert!(sources["elastos-server/src/main.rs"]
        .contains("&[\"/usr/bin/wslview\", \"/usr/bin/xdg-open\"]"));
    assert!(sources["elastos-server/src/setup/browser_linux.rs"]
        .contains("matches!(program, \"/usr/bin/python3\" | \"/usr/bin/sudo\")"));
    for (file, expression) in [
        (
            "elastos-server/src/setup.rs",
            "&[\"/usr/bin/tar\", \"/bin/tar\"]",
        ),
        (
            "elastos-server/src/api/gateway_server.rs",
            "&[\"/usr/bin/hostname\", \"/bin/hostname\"]",
        ),
        (
            "elastos-server/src/setup/browser_linux.rs",
            "&[\"/usr/bin/id\", \"/bin/id\"]",
        ),
        (
            "elastos-server/src/fixed_tools.rs",
            "candidates.iter().all(|path| path.starts_with('/'))",
        ),
    ] {
        assert!(
            sources[file].contains(expression),
            "fixed locations changed: {file}"
        );
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    assert!(
        std::fs::read_to_string(root.join("scripts/browser-vm-linux-network.py"))
            .unwrap()
            .contains("for directory in ('/usr/sbin', '/usr/bin', '/sbin', '/bin'):")
    );
}
