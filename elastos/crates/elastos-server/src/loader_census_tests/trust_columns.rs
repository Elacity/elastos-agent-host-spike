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

fn own_command_verified_when(windows: bool) -> &'static str {
    if windows {
        "installed release no-follow file admission is unsupported on Windows; No trusted source configured on a source Home"
    } else {
        "at-every-start"
    }
}

fn home_renderer_verified_when(windows: bool) -> &'static str {
    if windows {
        "Home CLI renderer is an invalid native executable; Windows refuses after header read, before signed admission"
    } else {
        "at-every-start"
    }
}

fn own_command_trust_root(windows: bool) -> &'static str {
    if windows {
        "none"
    } else {
        "release-signature"
    }
}

fn managed_runtime_verified_when(windows: bool) -> &'static str {
    if windows {
        "managed Runtime process ownership is unsupported on Windows"
    } else {
        "at-every-start"
    }
}

/// Windows refuses managed ownership before any release signature is read.
fn managed_runtime_trust_root(windows: bool) -> &'static str {
    if windows {
        "none"
    } else {
        "release-signature"
    }
}

/// Evaluate the supported Linux/macOS/Windows matrix only; `false` means Linux/macOS.
fn columns() -> Vec<TrustColumn> {
    columns_for(cfg!(windows))
}

fn columns_for(windows: bool) -> Vec<TrustColumn> {
    vec![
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
            verified_when: "macOS by-path load; host-limited (no fd-exec); no hash check at load",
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
            verified_when: "macOS by-path load; host-limited (no fd-exec); no hash check at load",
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
            class: "other",
            trust_root: "none",
            verified_when: "never",
            evidence: ["Command::new", "(\"hostname\")"].concat(),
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
            evidence: ["Command::new", "(\"rustc\")"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/chat_cmd.rs",
            function: "return_to_home_if_requested",
            call: "command",
            class: "own-binary",
            trust_root: own_command_trust_root(windows),
            verified_when: own_command_verified_when(windows),
            evidence: ["Command::ne", "w(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/gateway_cmd.rs",
            function: "register_installed_ipfs_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: super::signed_start_root(windows),
            verified_when: super::provider_verified_when(
                windows,
                "register_installed_ipfs_provider",
            ),
            evidence: [
                "ProviderBr",
                "idge::spawn; ",
                provider_evidence(windows, "register_installed_ipfs_provider"),
            ]
            .concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/home_cmd.rs",
            function: "run_action",
            call: "command",
            class: "own-binary",
            trust_root: own_command_trust_root(windows),
            verified_when: own_command_verified_when(windows),
            evidence: ["Command::ne", "w(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/home_cmd.rs",
            function: "run_capsule_action",
            call: "command",
            class: "own-binary",
            trust_root: own_command_trust_root(windows),
            verified_when: own_command_verified_when(windows),
            evidence: ["Command::ne", "w(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/home_cmd.rs",
            function: "run_home_cli_renderer",
            call: "command",
            class: "release-component",
            trust_root: super::signed_start_root(windows),
            verified_when: home_renderer_verified_when(windows),
            evidence: ["Command::ne", "w(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "get_content_registry_with_local_ipfs_backend",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: super::signed_start_root(windows),
            verified_when: super::provider_verified_when(
                windows,
                "get_content_registry_with_local_ipfs_backend",
            ),
            evidence: [
                "ProviderBr",
                "idge::spawn; ",
                provider_evidence(windows, "get_content_registry_with_local_ipfs_backend"),
            ]
            .concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "get_operator_ipfs_bridge",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: super::signed_start_root(windows),
            verified_when: super::provider_verified_when(windows, "get_operator_ipfs_bridge"),
            evidence: [
                "ProviderBr",
                "idge::spawn; ",
                provider_evidence(windows, "get_operator_ipfs_bridge"),
            ]
            .concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/main.rs",
            function: "get_tunnel_bridge",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: super::signed_start_root(windows),
            verified_when: super::provider_verified_when(windows, "get_tunnel_bridge"),
            evidence: [
                "ProviderBr",
                "idge::spawn; ",
                provider_evidence(windows, "get_tunnel_bridge"),
            ]
            .concat(),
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
        TrustColumn {
            file: "elastos-server/src/protected_content_runtime.rs",
            function: "register_inactive_custody_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: super::signed_start_root(windows),
            verified_when: super::provider_verified_when(
                windows,
                "register_inactive_custody_provider",
            ),
            evidence: [
                "ProviderBr",
                "idge::spawn; ",
                provider_evidence(windows, "register_inactive_custody_provider"),
            ]
            .concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/protected_content_runtime.rs",
            function: "register_protect_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: super::signed_start_root(windows),
            verified_when: super::provider_verified_when(windows, "register_protect_provider"),
            evidence: [
                "ProviderBr",
                "idge::spawn; ",
                provider_evidence(windows, "register_protect_provider"),
            ]
            .concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/protected_content_runtime.rs",
            function: "register_protected_content_decrypt_provider",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: super::signed_start_root(windows),
            verified_when: super::provider_verified_when(
                windows,
                "register_protected_content_decrypt_provider",
            ),
            evidence: [
                "ProviderBr",
                "idge::spawn; ",
                provider_evidence(windows, "register_protected_content_decrypt_provider"),
            ]
            .concat(),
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
            trust_root: managed_runtime_trust_root(windows),
            verified_when: managed_runtime_verified_when(windows),
            evidence: ["Command::ne", "w(prepared.exec_path())"].concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/runtime_control.rs",
            function: "ensure_managed_runtime",
            call: "spawn()",
            class: "own-binary",
            trust_root: managed_runtime_trust_root(windows),
            verified_when: managed_runtime_verified_when(windows),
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
            evidence: [
                "Command::new",
                "(shell_path); caller-owned signed admission, command builder only",
            ]
            .concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "register_availability_provider_plane",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: super::signed_start_root(windows),
            verified_when: super::provider_verified_when(
                windows,
                "register_availability_provider_plane",
            ),
            evidence: [
                "ProviderBr",
                "idge::spawn; ",
                provider_evidence(windows, "register_availability_provider_plane"),
            ]
            .concat(),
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
            trust_root: super::signed_start_root(windows),
            verified_when: super::provider_verified_when(
                windows,
                "register_ipfs_provider_plane_with_role",
            ),
            evidence: [
                "ProviderBr",
                "idge::spawn; ",
                provider_evidence(windows, "register_ipfs_provider_plane_with_role"),
            ]
            .concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/server_infra.rs",
            function: "setup_server_infrastructure_impl",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: super::signed_start_root(windows),
            verified_when: super::provider_verified_when(
                windows,
                "setup_server_infrastructure_impl",
            ),
            evidence: [
                "ProviderBr",
                "idge::spawn; ",
                provider_evidence(windows, "setup_server_infrastructure_impl"),
            ]
            .concat(),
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
            trust_root: super::signed_start_root(windows),
            verified_when: super::provider_verified_when(windows, "get_site_bridge"),
            evidence: [
                "ProviderBr",
                "idge::spawn; ",
                provider_evidence(windows, "get_site_bridge"),
            ]
            .concat(),
            os_path: "",
        },
        TrustColumn {
            file: "elastos-server/src/site_cmd.rs",
            function: "get_tunnel_bridge",
            call: "ProviderBridge::spawn",
            class: "n/a",
            trust_root: super::signed_start_root(windows),
            verified_when: super::provider_verified_when(windows, "get_tunnel_bridge"),
            evidence: [
                "ProviderBr",
                "idge::spawn; ",
                provider_evidence(windows, "get_tunnel_bridge"),
            ]
            .concat(),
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
            trust_root: super::signed_start_root(windows),
            verified_when: super::provider_verified_when(windows, "spawn_webspace_bridge"),
            evidence: [
                "ProviderBr",
                "idge::spawn; ",
                provider_evidence(windows, "spawn_webspace_bridge"),
            ]
            .concat(),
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

fn assert_caller_paths(sources: &BTreeMap<String, String>, windows: bool) {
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
        let column = columns_for(windows)
            .into_iter()
            .find(|column| (column.file, column.function) == row)
            .unwrap();
        assert_eq!(
            column.trust_root,
            // register_chain_provider_plane is cfg(unix); its census entry
            // records signed admission even when these tests run on Windows.
            if column.call == "ProviderBridge::spawn" && row.1 != "register_chain_provider_plane" {
                super::signed_start_root(windows)
            } else {
                "release-signature"
            }
        );
        let needle = if row.1 == "register_chain_provider_plane" {
            "checked_executable(data_dir)"
        } else if matches!(
            row.1,
            "register_protect_provider" | "register_protected_content_decrypt_provider"
        ) {
            "checked_native_provider(binary_path)"
        } else {
            "checked_native_provider_with_data_dir(data_dir, binary_path)"
        };
        let text = &sources[row.0];
        let code = source::code_only(text);
        assert!(
            code.match_indices(needle)
                .any(|(at, _)| source::enclosing_fn(&code, at) == row.1),
            "callee signed admission changed for {row:?}"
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

// The ruling's table corrections are separate from executable policy. Keep
// exact claims here so an old metadata value is a failing planted regression.
type CorrectedClaim = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

fn provider_evidence(windows: bool, function: &str) -> &'static str {
    if windows {
        super::provider_checks(windows, function)
    } else {
        "CheckedExecutable / verify_at_spawn checks signed release SHA-256; helper pins owed by P2-2 S6"
    }
}

fn corrected_claims_for(windows: bool) -> Vec<CorrectedClaim> {
    let mut claims = vec![];
    for (file, function) in [
        ("gateway_cmd.rs", "register_installed_ipfs_provider"),
        ("main.rs", "get_content_registry_with_local_ipfs_backend"),
        ("main.rs", "get_operator_ipfs_bridge"),
        ("main.rs", "get_tunnel_bridge"),
        (
            "protected_content_runtime.rs",
            "register_inactive_custody_provider",
        ),
        ("protected_content_runtime.rs", "register_protect_provider"),
        (
            "protected_content_runtime.rs",
            "register_protected_content_decrypt_provider",
        ),
        ("server_infra.rs", "register_availability_provider_plane"),
        ("server_infra.rs", "register_ipfs_provider_plane_with_role"),
        ("server_infra.rs", "setup_server_infrastructure_impl"),
        ("site_cmd.rs", "get_site_bridge"),
        ("site_cmd.rs", "get_tunnel_bridge"),
        ("webspace_cmd.rs", "spawn_webspace_bridge"),
    ] {
        claims.push((
            file,
            function,
            "ProviderBridge::spawn",
            super::provider_checks(windows, function),
            super::signed_start_root(windows),
            super::provider_verified_when(windows, function),
        ));
    }
    claims.extend([
        (
            "os_entry.rs",
            "macos_sandbox_command",
            "command",
            "macOS by-path load, host-limited (no fd-exec); no hash check at load",
            "none",
            "macOS by-path load; host-limited (no fd-exec); no hash check at load",
        ),
        (
            "os_entry.rs",
            "macos_launch",
            "spawn()",
            "macOS by-path load, host-limited (no fd-exec); no hash check at load",
            "none",
            "macOS by-path load; host-limited (no fd-exec); no hash check at load",
        ),
        (
            "home_cmd.rs",
            "run_home_cli_renderer",
            "command",
            super::home_renderer_checks(windows),
            super::signed_start_root(windows),
            home_renderer_verified_when(windows),
        ),
        (
            "serve_cmd.rs",
            "shell_capsule_command",
            "command",
            "none",
            "none",
            "never",
        ),
    ]);
    claims
}

fn assert_corrected_claims(listed: &[super::Row], columns: &[TrustColumn]) {
    assert_corrected_claims_for(listed, columns, cfg!(windows));
}

fn assert_corrected_claims_for(listed: &[super::Row], columns: &[TrustColumn], windows: bool) {
    for (file, function, call, checks, root, when) in corrected_claims_for(windows) {
        let row = listed
            .iter()
            .find(|row| row.file.ends_with(file) && row.function == function && row.call == call)
            .expect("corrected loader row");
        let column = columns
            .iter()
            .find(|column| {
                column.file == row.file && column.function == function && column.call == call
            })
            .expect("corrected trust column");
        assert_eq!(row.checks, checks, "checks for {file}::{function}");
        assert_eq!(column.trust_root, root, "root for {file}::{function}");
        assert_eq!(column.verified_when, when, "timing for {file}::{function}");
        if call == "ProviderBridge::spawn" {
            // Independent literals: the producer helpers cannot validate themselves.
            let phrases: &[&str] = if !windows {
                &[
                    "CheckedExecutable / verify_at_spawn checks signed release SHA-256",
                    "helper pins owed by P2-2 S6",
                ]
            } else {
                match function {
                    "register_inactive_custody_provider" | "register_protected_content_decrypt_provider" =>
                        &["require_isolated_provider refuses: provider process isolation is unsupported on Windows", "helper pins owed by P2-2 S6"],
                    "register_protect_provider" | "register_availability_provider_plane" | "register_ipfs_provider_plane_with_role" =>
                        &["CheckedExecutable+verify_at_spawn refuses on Windows before file open or digest check", "helper pins owed by P2-2 S6"],
                    "get_tunnel_bridge" | "get_site_bridge" =>
                        &["verify_component_binary reaches installed_component_entry: a PATH file in any install-root shape that installed_component_root_for_path accepts (exact <data_dir>/capsules/home-cli/bin/home-cli for name home-cli; exact <data_dir>/scripts/browser-vm-linux-network.py for name browser-vm-linux-network; exact <data_dir>/bin/<name>; exact <data_dir>/capsules/<name>/<name>; exact <current_exe parent>/../share/elastos/bin/<name>; <root>/bin/<name>; <root>/capsules/<name>/<name>) reaches the components.json manifest read / platform entry first (read/parse/component-entry failure, otherwise no platform entry for unknown-amd64 / unknown-arm64 / unknown-unknown with the shipped manifest); any other PATH file hits the dev/override path refusal", "refuses before provider file open or ProviderBridge::spawn", "helper pins owed by P2-2 S6"],
                    "setup_server_infrastructure_impl" =>
                        &["resolve_verified_native_provider_binary_with_bin_dir: missing the current platform checksum", "local verify_provider_binary reaches installed_component_entry: a PATH file in any install-root shape that installed_component_root_for_path accepts (exact <data_dir>/capsules/home-cli/bin/home-cli for name home-cli; exact <data_dir>/scripts/browser-vm-linux-network.py for name browser-vm-linux-network; exact <data_dir>/bin/<name>; exact <data_dir>/capsules/<name>/<name>; exact <current_exe parent>/../share/elastos/bin/<name>; <root>/bin/<name>; <root>/capsules/<name>/<name>) reaches the components.json manifest read / platform entry first (read/parse/component-entry failure, otherwise no platform entry for unknown-amd64 / unknown-arm64 / unknown-unknown with the shipped manifest); any other PATH file hits the dev/override path refusal", "refuses before provider file open or ProviderBridge::spawn", "helper pins owed by P2-2 S6"],
                    _ =>
                        &["resolve_verified_native_provider_binary_with_bin_dir: missing the current platform checksum", "refuses before provider file open or ProviderBridge::spawn", "helper pins owed by P2-2 S6"],
                }
            };
            if windows {
                let expected_when = match function {
                    "register_inactive_custody_provider" | "register_protected_content_decrypt_provider" =>
                        "Windows isolation guard refuses before signed admission or ProviderBridge::spawn",
                    "register_protect_provider" | "register_availability_provider_plane" | "register_ipfs_provider_plane_with_role" =>
                        "signed admission is attempted while the spawn argument is built, before ProviderBridge::spawn; verify_at_spawn refuses without opening the provider file",
                    "setup_server_infrastructure_impl" =>
                        "native resolver reaches missing the current platform checksum first; browser_available == false skips Browser helpers and browser-engine-adapter; local component lookup: a PATH file in any install-root shape that installed_component_root_for_path accepts (exact <data_dir>/capsules/home-cli/bin/home-cli for name home-cli; exact <data_dir>/scripts/browser-vm-linux-network.py for name browser-vm-linux-network; exact <data_dir>/bin/<name>; exact <data_dir>/capsules/<name>/<name>; exact <current_exe parent>/../share/elastos/bin/<name>; <root>/bin/<name>; <root>/capsules/<name>/<name>) reaches manifest read / platform entry first; any other PATH file hits the dev/override path refusal; both stop before provider file open, signed admission or ProviderBridge::spawn",
                    "get_tunnel_bridge" | "get_site_bridge" =>
                        "a PATH file in any install-root shape that installed_component_root_for_path accepts (exact <data_dir>/capsules/home-cli/bin/home-cli for name home-cli; exact <data_dir>/scripts/browser-vm-linux-network.py for name browser-vm-linux-network; exact <data_dir>/bin/<name>; exact <data_dir>/capsules/<name>/<name>; exact <current_exe parent>/../share/elastos/bin/<name>; <root>/bin/<name>; <root>/capsules/<name>/<name>) reaches manifest read / platform entry first; any other PATH file hits the dev/override path refusal; both stop before provider file open, signed admission or ProviderBridge::spawn",
                    _ => "Windows platform lookup refuses before provider file open, signed admission or ProviderBridge::spawn",
                };
                assert_eq!(
                    column.verified_when, expected_when,
                    "Windows first-refusal timing for {file}::{function}"
                );
            }
            for phrase in phrases {
                assert!(
                    column.evidence.contains(phrase),
                    "checked provider scope for {file}::{function}: {phrase}"
                );
                if windows {
                    assert!(
                        row.checks.contains(phrase),
                        "Windows first gate for {file}::{function}: {phrase}"
                    );
                }
            }
        }
        if function == "run_home_cli_renderer" {
            let (checks, root, when) = if windows {
                (
                    "resolve_home_cli_renderer_program opens the renderer and reads a 64-byte header; Windows OS match refuses before signed admission",
                    "none",
                    "Home CLI renderer is an invalid native executable; Windows refuses after header read, before signed admission",
                )
            } else {
                ("checksum", "release-signature", "at-every-start")
            };
            assert_eq!(row.checks, checks, "independent renderer checks");
            assert_eq!(column.trust_root, root, "independent renderer root");
            assert_eq!(column.verified_when, when, "independent renderer timing");
        }
        if function == "shell_capsule_command" {
            assert!(
                column
                    .evidence
                    .contains("caller-owned signed admission, command builder only"),
                "shell builder caller-owned scope for {file}::{function}"
            );
        }
    }
    assert!(!listed
        .iter()
        .any(|row| row.file == "elastos-server/src/carrier.rs"
            && row.function == "start_carrier_node_with_network"));
    assert!(!columns
        .iter()
        .any(|row| row.file == "elastos-server/src/carrier.rs"
            && row.function == "start_carrier_node_with_network"));
}

fn document_claims() -> Vec<CorrectedClaim> {
    let mut claims = corrected_claims_for(false);
    claims.extend(
        corrected_claims_for(true).into_iter().filter(|claim| {
            claim.2 == "ProviderBridge::spawn" || claim.1 == "run_home_cli_renderer"
        }),
    );
    claims
}

fn assert_census_document(doc: &str) {
    for (file, function, call, checks, root, when) in document_claims() {
        let line = format!("| `{file}::{function}` | `{call}` | {checks} | {root} | {when} |");
        assert_eq!(
            doc.lines().filter(|candidate| *candidate == line).count(),
            1,
            "census document claim changed: {file}::{function}"
        );
        assert_eq!(
            doc.matches(&format!("`{file}::{function}`")).count(),
            if call == "ProviderBridge::spawn" || function == "run_home_cli_renderer" {
                2
            } else {
                1
            },
            "duplicate document claim: {file}::{function}"
        );
    }
    assert!(doc.contains("~~`carrier.rs::start_carrier_node_with_network` / `Router::spawn`~~: in-process router; removed from the executable-loader census."));
}

#[test]
fn census_document_rejects_each_planted_old_row() {
    let doc = include_str!("../../../../../docs/LOADER_CENSUS.md");
    assert_census_document(doc);
    for (file, function, call, checks, root, when) in document_claims() {
        let current = format!("| `{file}::{function}` | `{call}` | {checks} | {root} | {when} |");
        let wrong = doc.replace(
            &current,
            &format!("| `{file}::{function}` | `{call}` | stale claim | none | never |"),
        );
        assert!(
            std::panic::catch_unwind(|| assert_census_document(&wrong)).is_err(),
            "old document row accepted: {file}::{function}"
        );
    }
    let wrong = doc.replace(
        "in-process router; removed from the executable-loader census.",
        "host process; checksum checked at load.",
    );
    assert!(std::panic::catch_unwind(|| assert_census_document(&wrong)).is_err());
}

#[test]
fn corrected_rows_reject_each_planted_old_claim() {
    for windows in [false, true] {
        let listed = super::rows_for(windows);
        let overlay = columns_for(windows);
        assert_corrected_claims_for(&listed, &overlay, windows);
        let mut plants = 0;
        for (file, function, call, _, _, _) in corrected_claims_for(windows) {
            let index = listed
                .iter()
                .position(|row| {
                    row.file.ends_with(file) && row.function == function && row.call == call
                })
                .unwrap();
            let ci = overlay
                .iter()
                .position(|row| {
                    row.file == listed[index].file && row.function == function && row.call == call
                })
                .unwrap();
            let mut wrong = listed.clone();
            wrong[index].checks = if function == "shell_capsule_command" {
                "checksum"
            } else if function == "run_home_cli_renderer" || function == "macos_sandbox_command" {
                "none"
            } else if function == "macos_launch" {
                "checked storage+Seatbelt profile"
            } else {
                "checksum"
            };
            assert!(
                std::panic::catch_unwind(|| assert_corrected_claims_for(&wrong, &overlay, windows))
                    .is_err(),
                "old checks accepted: {file}::{function}"
            );
            plants += 1;
            for field in ["root", "timing", "scope"] {
                if field == "scope"
                    && call != "ProviderBridge::spawn"
                    && function != "shell_capsule_command"
                {
                    continue;
                }
                let mut wrong = overlay.clone();
                match field {
                    "root" => {
                        wrong[ci].trust_root = if overlay[ci].trust_root == "none" {
                            "release-signature"
                        } else {
                            "components-json-in-data-dir"
                        }
                    }
                    "timing" => {
                        wrong[ci].verified_when = if overlay[ci].verified_when == "at-every-start" {
                            "never"
                        } else {
                            "at-every-start"
                        }
                    }
                    _ => {
                        wrong[ci].evidence = if function == "shell_capsule_command" {
                            ["Command::new", "(shell_path)"].concat()
                        } else {
                            ["ProviderBr", "idge::spawn"].concat()
                        }
                    }
                }
                assert!(
                    std::panic::catch_unwind(|| assert_corrected_claims_for(
                        &listed, &wrong, windows
                    ))
                    .is_err(),
                    "old {field} accepted: {file}::{function}"
                );
                plants += 1;
            }
        }
        let mut wrong = listed.clone();
        wrong.push(super::row(
            "elastos-server/src/carrier.rs",
            "start_carrier_node_with_network",
            "spawn()",
            "host process",
            "none",
            "P2-8",
            1,
        ));
        assert!(std::panic::catch_unwind(|| assert_corrected_claims_for(
            &wrong, &overlay, windows
        ))
        .is_err());
        let mut wrong = overlay.clone();
        let mut carrier = overlay[0].clone();
        carrier.file = "elastos-server/src/carrier.rs";
        carrier.function = "start_carrier_node_with_network";
        wrong.push(carrier);
        assert!(
            std::panic::catch_unwind(|| assert_corrected_claims_for(&listed, &wrong, windows))
                .is_err()
        );
        println!(
            "windows={windows} corrected claims={} rejected metadata plants={}",
            corrected_claims_for(windows).len(),
            plants + 2
        );
    }
}

#[test]
fn trust_columns_cover_each_loader_and_bind_to_source() {
    let listed = rows();
    let columns = columns();
    assert_corrected_claims(&listed, &columns);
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

    assert_caller_paths(&sources, cfg!(windows));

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
    let clean = source::production_sources();
    for windows in [false, true] {
        assert_caller_paths(&clean, windows);
        let mut sources = clean.clone();
        let file = "elastos-server/src/server_infra.rs";
        sources.get_mut(file).unwrap().push_str(
            "\nfn planted_caller(registry: &std::sync::Arc<elastos_runtime::provider::ProviderRegistry>, path: &std::path::Path) { let _ = elastos_server::protected_content_runtime::register_protect_provider(registry, path); }\n",
        );
        let panic = std::panic::catch_unwind(|| assert_caller_paths(&sources, windows))
            .expect_err("planted production caller must fail");
        let message = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .expect("caller assertion panic message");
        assert!(message.contains("production callers changed for elastos-server/src/protected_content_runtime.rs::register_protect_provider"), "unexpected panic: {message}");
        assert!(
            message.contains("planted_caller"),
            "plant missing: {message}"
        );
    }
}

#[test]
fn commented_out_callee_admission_turns_caller_path_red() {
    let mut sources = source::production_sources();
    assert_caller_paths(&sources, cfg!(windows));
    let text = sources
        .get_mut("elastos-server/src/protected_content_runtime.rs")
        .unwrap();
    let needle = "checked_native_provider(binary_path)";
    let code = source::code_only(text);
    let at = code
        .match_indices(needle)
        .find(|(at, _)| source::enclosing_fn(&code, *at) == "register_protect_provider")
        .unwrap()
        .0;
    text.replace_range(
        at..at + needle.len(),
        &format!("/* {needle} */ unchecked_provider(binary_path)"),
    );
    assert!(std::panic::catch_unwind(|| assert_caller_paths(&sources, cfg!(windows))).is_err());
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
    assert_trust_column_counts(cfg!(windows));
}

fn assert_trust_column_counts(windows: bool) {
    let columns = columns_for(windows);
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
    // Measured by the offline loader_census / trust_columns / start_census
    // run. macOS path loads are a separate host-limited timing category.
    println!("loader trust rows={} classes={classes:?} roots={roots:?} verified_when={times:?} to_gate={to_gate}", columns.len());
    assert_eq!(columns.len(), 105);
    assert_eq!(classes.get("n/a"), Some(&57));
    assert_eq!(classes.get("os-tool"), Some(&2));
    assert_eq!(classes.get("other"), Some(&36));
    assert_eq!(classes.get("own-binary"), Some(&5));
    assert_eq!(classes.get("release-component"), Some(&5));
    assert_eq!(roots.get("components-json-in-data-dir"), Some(&1));
    assert_eq!(roots.get("content-cid"), Some(&3));
    assert_eq!(roots.get("publisher-did-signature"), Some(&2));
    assert_eq!(
        roots.get("publisher-did-signature+home-device-approval"),
        Some(&1)
    );
    // Windows refuses 3 own commands, 2 managed starts, 13 provider rows,
    // and 1 renderer without a successful signed admission. Count the isolation,
    // dev-path, platform-lookup and verify_at_spawn refusal timings separately.
    let refused_signed_starts = if windows { 19 } else { 0 };
    assert_eq!(roots.get("none"), Some(&(44 + refused_signed_starts)));
    assert_eq!(
        roots.get("release-signature"),
        Some(&(45 - refused_signed_starts))
    );
    assert_eq!(
        roots.get("release-signature or source Home dev-pinned image"),
        Some(&1)
    );
    assert_eq!(roots.get("staged-cid"), Some(&8));
    assert_eq!(
        times.get("at-every-start"),
        Some(&(45 - refused_signed_starts))
    );
    if windows {
        assert_eq!(times.get(home_renderer_verified_when(true)), Some(&1));
        assert_eq!(times.get(own_command_verified_when(windows)), Some(&3));
        assert_eq!(times.get(managed_runtime_verified_when(windows)), Some(&2));
        assert_eq!(
            times.get(super::provider_verified_when(
                true,
                "register_protect_provider"
            )),
            Some(&3)
        );
        assert_eq!(
            times.get(
                "Windows isolation guard refuses before signed admission or ProviderBridge::spawn"
            ),
            Some(&2)
        );
        assert_eq!(
            times.get(super::provider_verified_when(true, "get_tunnel_bridge")),
            Some(&3)
        );
        assert_eq!(
            times.get(super::provider_verified_when(
                true,
                "setup_server_infrastructure_impl"
            )),
            Some(&1)
        );
        assert_eq!(
            times.get(super::provider_verified_when(
                true,
                "get_operator_ipfs_bridge"
            )),
            Some(&4)
        );
    }
    assert_eq!(
        times.get("macOS by-path load; host-limited (no fd-exec); no hash check at load"),
        Some(&2)
    );
    assert_eq!(times.get("at-install-only"), Some(&7));
    assert_eq!(times.get("at-stage-and-start"), Some(&9));
    assert_eq!(times.get("never"), Some(&42));
    assert_eq!(to_gate, if windows { 31 } else { 30 });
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
            code.match_indices(needle)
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

// Every return arm and fallthrough is part of the census decision. A new shape
// requires an explicit row/document update and a new shape plant.
const INSTALLED_COMPONENT_ROOT_CLASSIFIER: &str = r#"fn installed_component_root_for_path(data_dir: &Path, name: &str, path: &Path) -> Option<PathBuf> {
    if name == "home-cli" && path == data_dir.join("capsules/home-cli/bin/home-cli") {
        return Some(data_dir.to_path_buf());
    }
    // Browser host setup executes this exact release-owned script through Python.
    if name == "browser-vm-linux-network"
        && path == data_dir.join("scripts/browser-vm-linux-network.py")
    {
        return Some(data_dir.to_path_buf());
    }

    let installed_bin = data_dir.join("bin").join(name);
    if path == installed_bin {
        return Some(data_dir.to_path_buf());
    }

    let installed_capsule = data_dir.join("capsules").join(name).join(name);
    if path == installed_capsule {
        return Some(data_dir.to_path_buf());
    }

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            let exe_root = exe_dir.join("../share/elastos");
            if path == exe_root.join("bin").join(name) {
                return Some(exe_root);
            }
        }
    }

    if path.file_name().and_then(|value| value.to_str()) != Some(name) {
        return None;
    }

    let parent = path.parent()?;
    if parent.file_name().and_then(|value| value.to_str()) == Some("bin") {
        return parent.parent().map(Path::to_path_buf);
    }

    let capsule_dir = parent;
    if capsule_dir.file_name().and_then(|value| value.to_str()) != Some(name) {
        return None;
    }
    let capsules_root = capsule_dir.parent()?;
    if capsules_root.file_name().and_then(|value| value.to_str()) != Some("capsules") {
        return None;
    }
    capsules_root.parent().map(Path::to_path_buf)
}"#;

/// Each edge is read from production code, independently of the row strings.
/// The final edges pin the refusal and its order before provider byte verification.
fn windows_provider_binds() -> Vec<(&'static str, &'static str, String)> {
    let mut binds = vec![];
    let mut bind = |file, function, needle: &str| binds.push((file, function, needle.to_owned()));
    let protected = "elastos-server/src/protected_content_runtime.rs";
    for (function, role) in [
        ("register_inactive_custody_provider", "custody"),
        ("register_protected_content_decrypt_provider", "decrypt"),
    ] {
        bind(
            protected,
            function,
            &format!("#[cfg(windows)]\n    require_isolated_provider(\"{role}\")?;"),
        );
    }
    bind(
        protected,
        "require_isolated_provider",
        "format!(\"{provider} provider process isolation is unsupported on Windows\")",
    );
    for (file, function, needle) in [
        (protected, "register_protect_provider", "&checked_native_provider(binary_path)"),
        ("elastos-server/src/server_infra.rs", "register_availability_provider_plane", "&checked_native_provider_with_data_dir(data_dir, binary_path)"),
        ("elastos-server/src/server_infra.rs", "register_ipfs_provider_plane_with_role", "&checked_native_provider_with_data_dir(data_dir, binary_path)"),
        ("elastos-server/src/gateway_cmd.rs", "register_installed_ipfs_provider", "resolve_verified_native_provider_binary_with_data_dir("),
        ("elastos-server/src/main.rs", "get_content_registry_with_local_ipfs_backend", "verified_ipfs_provider_binary()?"),
        ("elastos-server/src/main.rs", "get_operator_ipfs_bridge", "verified_ipfs_provider_binary()?"),
        ("elastos-server/src/main.rs", "verified_ipfs_provider_binary", "resolve_verified_native_provider_binary(\"ipfs-provider\")?"),
        ("elastos-server/src/main.rs", "get_tunnel_bridge", "verify_component_binary(\"tunnel-provider\", &binary)?"),
        ("elastos-server/src/webspace_cmd.rs", "spawn_webspace_bridge", "resolve_webspace_provider_binary()?"),
        ("elastos-server/src/webspace_cmd.rs", "resolve_webspace_provider_binary", "resolve_verified_native_provider_binary(\"webspace-provider\")?"),
        ("elastos-server/src/site_cmd.rs", "get_site_bridge", "get_site_binary()?"),
        ("elastos-server/src/site_cmd.rs", "get_tunnel_bridge", "get_tunnel_binary()?"),
        ("elastos-server/src/site_cmd.rs", "get_site_binary", "crate::resolve_verified_provider_binary("),
        ("elastos-server/src/site_cmd.rs", "get_tunnel_binary", "crate::resolve_verified_provider_binary("),
        ("elastos-server/src/server_infra.rs", "setup_server_infrastructure_impl", "crate::setup::verify_installed_component_binary(&data_dir, name, path)?"),
        ("elastos-server/src/server_infra.rs", "setup_server_infrastructure_impl", "if let Err(e) = verify_provider_binary(\"drm-provider\", &path)"),
        ("elastos-server/src/binaries.rs", "resolve_verified_provider_binary", "verify_component_binary(name, &path)?"),
        ("elastos-server/src/binaries.rs", "verify_component_binary", "verify_component_binary_with_data_dir(&data_dir, name, path)"),
        ("elastos-server/src/binaries.rs", "verify_component_binary_with_data_dir", "setup::verify_installed_component_binary(data_dir, name, path)?"),
        ("elastos-server/src/binaries.rs", "resolve_verified_native_provider_binary", "resolve_verified_native_provider_binary_with_data_dir(&data_dir, name)?"),
        ("elastos-server/src/binaries.rs", "resolve_verified_native_provider_binary_with_data_dir", "resolve_verified_native_provider_binary_with_bin_dir(data_dir, name, bin_dir.as_deref())"),
        ("elastos-server/src/binaries.rs", "resolve_verified_native_provider_binary_with_bin_dir", "resolve_verified_native_row_with_bin_dir(data_dir, name, bin_dir)?"),
        ("elastos-server/src/binaries.rs", "resolve_verified_native_row_with_bin_dir", "setup::resolve_platform_info(component, &setup::detect_platform())"),
        ("elastos-server/src/binaries.rs", "resolve_verified_native_row_with_bin_dir", "anyhow::anyhow!(\n                \"component '{}' is missing the current platform checksum\""),
        ("elastos-server/src/setup.rs", "installed_component_entry", "resolve_platform_info(&component, &platform)"),
        ("elastos-server/src/setup.rs", "installed_component_entry", "anyhow::anyhow!(\n                \"cannot verify installed component '{}' at {}: no platform entry for {}\""),
        ("elastos-server/src/binaries.rs", "checked_native_provider_with_data_dir", "setup::verify_installed_component_start(data_dir, name, path)"),
        ("elastos-server/src/binaries.rs", "checked_native_provider_with_data_dir", "CheckedExecutable::refused("),
        ("elastos-server/src/setup.rs", "source_home_dev_mode", "#[cfg(windows)]\n    {"),
        ("elastos-server/src/installed_release.rs", "open_regular", "std::io::ErrorKind::Unsupported"),
        ("elastos-runtime/src/provider/bridge_windows.rs", "spawn", "Err(refuse_checked(binary_path))"),
        ("elastos-runtime/src/provider/bridge_windows.rs", "refuse_checked", "binary_path.verify_at_spawn()"),
        ("elastos-runtime/src/provider/checked_executable_windows.rs", "verify_at_spawn", "Err(WINDOWS_CHECKED_PROVIDER.to_owned())"),
    ] {
        bind(file, function, needle);
    }
    let infra = "elastos-server/src/server_infra.rs";
    for name in [
        "localhost-provider",
        "content-block-graph-provider",
        "object-provider",
        "webspace-provider",
        "ipfs-provider",
        "model-provider",
        "chain-provider",
        "net-provider",
        "exit-provider",
        "browser-engine-adapter",
    ] {
        bind(
            infra,
            "setup_server_infrastructure_impl",
            &format!("binaries::resolve_verified_native_provider_binary(\"{name}\")"),
        );
    }
    bind(
        infra,
        "setup_server_infrastructure_impl",
        "binaries::resolve_verified_native_provider_binary(MEDIA_PROVIDER_ID)",
    );
    for name in [
        "availability-provider",
        "browser-local-exit",
        "drm-provider",
        "rights-provider",
        "key-provider",
        "decrypt-provider",
        "protected-content-decrypt-provider",
        "protected-content-protect-provider",
        "custody-provider",
    ] {
        bind(
            infra,
            "setup_server_infrastructure_impl",
            &format!("verify_provider_binary(\"{name}\", &path)"),
        );
    }
    for needle in [
        "let browser_available =\n        elastos_server::setup::browser_available(&elastos_server::setup::detect_platform());",
        "if let Some(local_exit_config) = browser_available\n        .then(|| browser_local_exit_config_from_env(&data_dir))\n        .flatten()",
        "let browser_engine_adapter = if browser_available {\n        binaries::resolve_verified_native_provider_binary(\"browser-engine-adapter\")\n    } else {\n        Ok(None)\n    };",
    ] {
        bind(infra, "setup_server_infrastructure_impl", needle);
    }
    let home = "elastos-server/src/home_cmd.rs";
    for needle in [
        "let renderer = resolve_home_cli_renderer_program(data_dir)?;",
        "crate::setup::verify_installed_component_start(data_dir, HOME_CLI_CAPSULE_NAME, &renderer)?",
    ] {
        bind(home, "run_home_cli_renderer", needle);
    }
    for needle in [
        "let mut header = [0u8; 64];",
        "fs::File::open(&installed)?",
        ".read_exact(&mut header)",
        "let native = match (std::env::consts::OS, std::env::consts::ARCH)",
        "_ => false,",
        "if !native {\n        anyhow::bail!(\n            \"Home CLI renderer is an invalid native executable: {}\"",
    ] {
        bind(home, "resolve_home_cli_renderer_program", needle);
    }
    let setup = "elastos-server/src/setup.rs";
    // Pin the complete OS/architecture mapping, including the Windows fallbacks.
    bind(
        setup,
        "detect_platform",
        r#"let os = if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "unknown"
    };

    let arch = if cfg!(target_arch = "x86_64") {
        "amd64"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "unknown"
    };

    format!("{}-{}", os, arch)"#,
    );
    bind(
        setup,
        "installed_component_entry",
        r#"let Some(install_root) = installed_component_root_for_path(data_dir, name, path) else {
        anyhow::bail!(
            "{} must resolve from an installed runtime path, got dev/override path {}",
            name,
            path.display()
        );
    };"#,
    );
    for needle in [
        "let Some(install_root) = installed_component_root_for_path(data_dir, name, path) else {",
        "anyhow::bail!(\n            \"{} must resolve from an installed runtime path, got dev/override path {}\"",
        "let manifest_path = install_root.join(\"components.json\");",
        "None => fs::read(&manifest_path).map_err(|e| {",
        "serde_json::from_slice(&manifest_bytes).map_err(|e| {",
        "let component = manifest.external.remove(name).ok_or_else(|| {",
        "let platform = detect_platform();",
    ] {
        bind(setup, "installed_component_entry", needle);
    }
    bind(
        setup,
        "installed_component_root_for_path",
        INSTALLED_COMPONENT_ROOT_CLASSIFIER
            .split_once('\n')
            .unwrap()
            .1,
    );
    for needle in [
        "if let Some(path_dirs) = std::env::var_os(\"PATH\")",
        "for dir in std::env::split_paths(&path_dirs) {\n            let candidate = dir.join(name);\n            if candidate.is_file() {\n                return Some(candidate);\n            }",
    ] {
        bind("elastos-server/src/binaries.rs", "find_installed_provider_binary", needle);
    }
    binds
}

fn assert_windows_provider_sources(sources: &BTreeMap<String, String>) {
    for (file, function, needle) in windows_provider_binds() {
        let text = &sources[file];
        let code = source::code_only(text);
        assert!(
            text.match_indices(&needle).any(|(at, _)| {
                source::enclosing_fn(&code, at) == function
                    && !code[at..at + needle.len()].trim().is_empty()
            }),
            "Windows first refusal changed: {file}::{function}: {needle}"
        );
    }
    let index = super::function_index(sources);
    let body = &index["installed_component_root_for_path"]
        .iter()
        .find(|(file, _)| file == "elastos-server/src/setup.rs")
        .expect("install-root classifier")
        .1;
    let expected = source::code_only(INSTALLED_COMPONENT_ROOT_CLASSIFIER);
    assert_eq!(
        body,
        &super::brace_body(&expected, 0).unwrap(),
        "installed_component_root_for_path return arms changed; update all four Windows rows and shape plants"
    );
    // The resolver and installed component lookup each return before byte checks.
    for (file, function, first, later) in [
        (
            "elastos-server/src/home_cmd.rs",
            "run_home_cli_renderer",
            "resolve_home_cli_renderer_program(data_dir)?",
            "verify_installed_component_start(",
        ),
        (
            "elastos-server/src/home_cmd.rs",
            "resolve_home_cli_renderer_program",
            "let mut header = [0u8; 64];",
            "fs::File::open(&installed)?",
        ),
        (
            "elastos-server/src/home_cmd.rs",
            "resolve_home_cli_renderer_program",
            ".read_exact(&mut header)",
            "let native = match",
        ),
        (
            "elastos-server/src/home_cmd.rs",
            "resolve_home_cli_renderer_program",
            "_ => false,",
            "if !native {",
        ),
        (
            "elastos-server/src/setup.rs",
            "installed_component_entry",
            "got dev/override path",
            "let manifest_path = install_root.join(\"components.json\");",
        ),
        (
            "elastos-server/src/setup.rs",
            "installed_component_entry",
            "None => fs::read(&manifest_path)",
            "serde_json::from_slice(&manifest_bytes)",
        ),
        (
            "elastos-server/src/setup.rs",
            "installed_component_entry",
            "let component = manifest.external.remove(name)",
            "let platform = detect_platform();",
        ),
        (
            "elastos-server/src/binaries.rs",
            "resolve_verified_native_row_with_bin_dir",
            "missing the current platform checksum",
            "setup::verify_installed_component_binary(",
        ),
        (
            "elastos-server/src/setup.rs",
            "verify_installed_component_binary",
            "installed_component_entry(",
            "verify_installed_component_bytes(",
        ),
        (
            "elastos-server/src/protected_content_runtime.rs",
            "register_inactive_custody_provider",
            "require_isolated_provider(",
            "checked_native_provider_with_data_dir(",
        ),
        (
            "elastos-server/src/protected_content_runtime.rs",
            "register_protected_content_decrypt_provider",
            "require_isolated_provider(",
            "checked_native_provider(",
        ),
    ] {
        let text = &sources[file];
        let code = source::code_only(text);
        let at = |needle| {
            text.match_indices(needle)
                .find(|(at, _)| source::enclosing_fn(&code, *at) == function)
                .unwrap()
                .0
        };
        assert!(
            at(first) < at(later),
            "Windows refusal order changed: {file}::{function}"
        );
    }
    let index = super::function_index(sources);
    let body = &index["verify_at_spawn"]
        .iter()
        .find(|(file, _)| file == "elastos-runtime/src/provider/checked_executable_windows.rs")
        .unwrap()
        .1;
    for operation in [
        "File::open",
        "OpenOptions",
        "fs::read",
        "file_matches_checksum",
        "Sha256",
    ] {
        assert!(
            !body.contains(operation),
            "Windows verify_at_spawn opens or hashes: {operation}"
        );
    }
}

#[test]
fn windows_first_refusal_source_binds_reject_each_removed_gate() {
    let clean = source::production_sources();
    assert_windows_provider_sources(&clean);
    for (file, function, needle) in windows_provider_binds() {
        let mut sources = clean.clone();
        let text = sources.get_mut(file).unwrap();
        let code = source::code_only(text);
        let at = text
            .match_indices(&needle)
            .find(|(at, _)| source::enclosing_fn(&code, *at) == function)
            .unwrap()
            .0;
        // A comment retains the old words but removes the executable guard/call.
        text.replace_range(at..at + needle.len(), &format!("/* {needle} */"));
        let panic = std::panic::catch_unwind(|| assert_windows_provider_sources(&sources))
            .expect_err("removed Windows gate must fail");
        let message = panic.downcast_ref::<String>().unwrap();
        assert!(
            message.contains(&format!(
                "Windows first refusal changed: {file}::{function}:"
            )),
            "unexpected panic: {message}"
        );
    }
}

#[test]
fn windows_install_root_shapes_reject_each_removed_or_added_arm() {
    let clean = source::production_sources();
    assert_windows_provider_sources(&clean);
    // One plant per successful return arm, including overlapping data-dir shapes.
    let arms = [
        r#"if name == "home-cli" && path == data_dir.join("capsules/home-cli/bin/home-cli") {
        return Some(data_dir.to_path_buf());
    }"#,
        r#"if name == "browser-vm-linux-network"
        && path == data_dir.join("scripts/browser-vm-linux-network.py")
    {
        return Some(data_dir.to_path_buf());
    }"#,
        "if path == installed_bin {\n        return Some(data_dir.to_path_buf());\n    }",
        "if path == installed_capsule {\n        return Some(data_dir.to_path_buf());\n    }",
        "if path == exe_root.join(\"bin\").join(name) {\n                return Some(exe_root);\n            }",
        "if parent.file_name().and_then(|value| value.to_str()) == Some(\"bin\") {\n        return parent.parent().map(Path::to_path_buf);\n    }",
        "capsules_root.parent().map(Path::to_path_buf)",
    ];
    assert_eq!(arms.len(), 7);
    for arm in arms {
        assert_eq!(INSTALLED_COMPONENT_ROOT_CLASSIFIER.matches(arm).count(), 1);
        let mut sources = clean.clone();
        let changed = INSTALLED_COMPONENT_ROOT_CLASSIFIER.replacen(arm, "return None;", 1);
        let text = sources.get_mut("elastos-server/src/setup.rs").unwrap();
        *text = text.replacen(INSTALLED_COMPONENT_ROOT_CLASSIFIER, &changed, 1);
        let panic = std::panic::catch_unwind(|| assert_windows_provider_sources(&sources))
            .expect_err("each install-root return arm needs a source bind");
        let message = panic.downcast_ref::<String>().unwrap();
        assert!(
            message.contains("installed_component_root_for_path"),
            "{message}"
        );
    }
    // Existing-arm needles alone cannot detect a new early return or fallthrough.
    for (needle, replacement) in [
        ("    if name == ", "    if path == data_dir.join(\"new-shape\") { return Some(data_dir.to_path_buf()); }\n    if name == "),
        ("    capsules_root.parent().map(Path::to_path_buf)", "    if path == data_dir.join(\"new-tail-shape\") { return Some(data_dir.to_path_buf()); }\n    capsules_root.parent().map(Path::to_path_buf)"),
    ] {
        let mut sources = clean.clone();
        let changed = INSTALLED_COMPONENT_ROOT_CLASSIFIER.replacen(needle, replacement, 1);
        let text = sources.get_mut("elastos-server/src/setup.rs").unwrap();
        *text = text.replacen(INSTALLED_COMPONENT_ROOT_CLASSIFIER, &changed, 1);
        let panic = std::panic::catch_unwind(|| assert_windows_provider_sources(&sources))
            .expect_err("an added install-root shape requires census review");
        let message = panic.downcast_ref::<String>().unwrap();
        assert!(message.contains("installed_component_root_for_path"), "{message}");
    }
}

#[test]
fn windows_infrastructure_timing_rejects_each_missing_decision() {
    let listed = super::rows_for(true);
    let overlay = columns_for(true);
    for branch in [
        "native resolver reaches missing the current platform checksum first",
        "browser_available == false skips Browser helpers and browser-engine-adapter",
        "local component lookup:",
    ] {
        let mut columns = overlay.clone();
        let column = columns
            .iter_mut()
            .find(|column| {
                column.function == "setup_server_infrastructure_impl"
                    && column.call == "ProviderBridge::spawn"
            })
            .unwrap();
        assert!(column.verified_when.contains(branch));
        column.verified_when = Box::leak(
            column
                .verified_when
                .replace(branch, "decision omitted")
                .into_boxed_str(),
        );
        let panic =
            std::panic::catch_unwind(|| assert_corrected_claims_for(&listed, &columns, true))
                .expect_err("infrastructure timing needs all three decisions");
        let message = panic.downcast_ref::<String>().unwrap();
        assert!(
            message.contains("setup_server_infrastructure_impl"),
            "{message}"
        );
    }
}

#[test]
fn windows_platform_rows_reject_the_old_windows_token() {
    let listed = super::rows_for(true);
    let overlay = columns_for(true);
    let mut plants = 0;
    for (i, row) in listed.iter().enumerate().filter(|(_, row)| {
        row.checks
            .contains("no platform entry for unknown-amd64 / unknown-arm64 / unknown-unknown")
    }) {
        let mut wrong = listed.clone();
        // Row metadata uses static strings; retain each small planted value for this test.
        wrong[i].checks = Box::leak(
            row.checks
                .replace("unknown-amd64 / unknown-arm64 / unknown-unknown", "Windows")
                .into_boxed_str(),
        );
        let mut columns = overlay.clone();
        let column = columns
            .iter_mut()
            .find(|column| {
                column.file == row.file
                    && column.function == row.function
                    && column.call == row.call
            })
            .unwrap();
        column.evidence = wrong[i].checks.to_owned();
        assert!(
            std::panic::catch_unwind(|| {
                assert_corrected_claims_for(&wrong, &columns, true);
            })
            .is_err(),
            "old platform token accepted: {}::{}",
            row.file,
            row.function
        );
        plants += 1;
    }
    assert_eq!(plants, 4);
}

#[test]
fn windows_path_rows_reject_each_missing_refusal_branch() {
    let listed = super::rows_for(true);
    let overlay = columns_for(true);
    assert_corrected_claims_for(&listed, &overlay, true);
    let mut plants = 0;
    for row in listed.iter().filter(|row| {
        row.checks
            .contains("installed_component_root_for_path accepts")
    }) {
        for branch in [
            "exact <data_dir>/capsules/home-cli/bin/home-cli for name home-cli",
            "exact <data_dir>/scripts/browser-vm-linux-network.py for name browser-vm-linux-network",
            "exact <data_dir>/bin/<name>",
            "exact <data_dir>/capsules/<name>/<name>",
            "exact <current_exe parent>/../share/elastos/bin/<name>",
            "<root>/bin/<name>",
            "<root>/capsules/<name>/<name>",
            "any other PATH file hits the dev/override path refusal",
        ] {
            // Keep the row and timing intact: independent evidence must require both branches.
            let mut columns = overlay.clone();
            let column = columns.iter_mut().find(|column| {
                column.file == row.file && column.function == row.function && column.call == row.call
            }).unwrap();
            assert!(column.evidence.contains(branch));
            column.evidence = column.evidence.replace(branch, "PATH file refusal");
            let panic = std::panic::catch_unwind(|| {
                assert_corrected_claims_for(&listed, &columns, true);
            }).expect_err("each PATH refusal branch needs independent evidence");
            let message = panic.downcast_ref::<String>().unwrap();
            assert!(message.contains("checked provider scope"), "{message}");
            assert!(message.contains(row.function), "{message}");
            plants += 1;
        }
    }
    assert_eq!(plants, 32);
}

#[test]
fn windows_renderer_rejects_signed_admission_before_resolution() {
    let mut sources = source::production_sources();
    assert_windows_provider_sources(&sources);
    let text = sources.get_mut("elastos-server/src/home_cmd.rs").unwrap();
    let resolver = "let renderer = resolve_home_cli_renderer_program(data_dir)?;";
    let admission = "let prepared =\n        crate::setup::verify_installed_component_start(data_dir, HOME_CLI_CAPSULE_NAME, &renderer)?;";
    let ordered = format!("{resolver}\n    {admission}");
    assert_eq!(text.matches(&ordered).count(), 1);
    *text = text.replace(&ordered, &format!("{admission}\n    {resolver}"));
    let panic = std::panic::catch_unwind(|| assert_windows_provider_sources(&sources))
        .expect_err("renderer admission reorder must fail");
    assert!(panic.downcast_ref::<String>().unwrap().contains(
        "Windows refusal order changed: elastos-server/src/home_cmd.rs::run_home_cli_renderer"
    ));
}

#[test]
fn windows_rows_and_counts_are_measured_on_every_host() {
    assert_windows_provider_sources(&source::production_sources());
    let listed = super::rows_for(true);
    let columns = columns_for(true);
    for row in &listed {
        assert!(
            super::allowed_checks(row.checks),
            "invalid Windows checks: {}::{}: {}",
            row.file,
            row.function,
            row.checks
        );
    }
    assert_eq!(
        listed
            .iter()
            .filter(|row| row.checks == super::home_renderer_checks(true))
            .count(),
        1
    );
    // Count the source-bound first-refusal categories.
    for (function, expected) in [
        ("register_inactive_custody_provider", 2),
        ("register_protect_provider", 3),
        ("get_operator_ipfs_bridge", 4),
        ("get_site_bridge", 3),
        ("setup_server_infrastructure_impl", 1),
    ] {
        assert_eq!(
            listed
                .iter()
                .filter(|row| row.checks == super::provider_checks(true, function))
                .count(),
            expected,
            "Windows provider checks for {function}"
        );
    }
    assert_corrected_claims_for(&listed, &columns, true);
    assert_trust_column_counts(true);
}
