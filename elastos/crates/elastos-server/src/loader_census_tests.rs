//! Census of production code entries that start or prepare executable bytes.
//! Each row names its authority inputs as they are today. A source call without
//! a row and a row whose enclosing function moves both fail this test.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use crate::start_census_tests as source;

struct Row {
    file: &'static str,
    function: &'static str,
    call: String,
    kind: &'static str,
    checks: &'static str,
    check_id: &'static str,
    count: usize,
}

fn row(
    file: &'static str,
    function: &'static str,
    call: impl Into<String>,
    kind: &'static str,
    checks: &'static str,
    check_id: &'static str,
    count: usize,
) -> Row {
    Row {
        file,
        function,
        call: call.into(),
        kind,
        checks,
        check_id,
        count,
    }
}

/// The authority input is local to the entry, not inherited from a caller's
/// name. `none` and `checksum` document paths that later slices must gate.
fn own_command_checks() -> &'static str {
    #[cfg(windows)]
    {
        "installed release no-follow file admission is unsupported on Windows; No trusted source configured on a source Home"
    }
    #[cfg(not(windows))]
    {
        "checksum"
    }
}

fn managed_runtime_checks() -> &'static str {
    #[cfg(windows)]
    {
        "managed Runtime process ownership is unsupported on Windows"
    }
    #[cfg(not(windows))]
    {
        "checksum"
    }
}

// The shell helper and both signed launches have left the production list.
// Keep their original authority rows and reject any return of these calls.
fn retired_shell_rows() -> [Row; 3] {
    [
        row(
            "elastos-server/src/main.rs",
            "serve_web_capsule",
            "spawn()",
            "host process",
            "CID+DID",
            "CORE-1 S7",
            0,
        ),
        row(
            "elastos-server/src/serve_cmd.rs",
            "run_serve",
            "spawn()",
            "host process",
            "CID+DID",
            "CORE-1 S7",
            0,
        ),
        row(
            "elastos-server/src/serve_cmd.rs",
            "shell_capsule_command",
            "command",
            "host process",
            "none",
            "P2-8",
            0,
        ),
    ]
}

fn rows() -> Vec<Row> {
    let confined_spawn = ["ProviderBridge::spawn", "_confined"].concat();
    let mut listed = vec![
        row(
            "elastos-server/src/worker_load_home.rs",
            "confined",
            "ProviderBridge::spawn",
            "installed app worker",
            "admitted rights+bound executable+OS confinement",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/provider_install.rs",
            "start_approved_provider_bundle_within",
            &confined_spawn,
            "confined provider",
            "signed bundle+closure+exact signed install grant+bound executable",
            "P2-10 S4",
            1,
        ),
        row(
            "elastos-provider-fence/src/stdio/linux.rs",
            "build",
            "command",
            "native provider",
            "admitted rights+checked directory+bound executable",
            "P2-8",
            1,
        ),
        // The Browser machine's own box: the same launchers, a wider policy.
        row(
            "elastos-provider-fence/src/stdio/linux.rs",
            "build_vm_host",
            "command",
            "native provider",
            "admitted rights+checked directory+bound executable",
            "P2-8",
            1,
        ),
        row(
            "elastos-provider-fence/src/stdio/macos.rs",
            "build_vm_host",
            "command",
            "host process",
            "fixed OS-tool: absolute path, no search",
            "P2-8",
            1,
        ),
        row(
            "elastos-provider-fence/src/stdio/macos.rs",
            "build",
            "command",
            "host process",
            "fixed OS-tool: absolute path, no search",
            "P2-8",
            1,
        ),
        row(
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_command",
            "spawn()",
            "host process",
            "CID+DID",
            "P2-8",
            1,
        ),
        row(
            "elastos-runtime/src/provider/failure_record.rs",
            "launch",
            "libc::fexecve",
            "confined provider or key-free worker",
            "admitted rights+bound executable+OS confinement",
            "B3 S10",
            1,
        ),
        row(
            "elastos-runtime/src/provider/chain_resolver.rs",
            "restart_once",
            "ProviderBridge::spawn",
            "native provider replacement after current release closure and authority check",
            "admitted rights+checked directory+bound executable",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/setup/verified_executable.rs",
            "attach_std",
            "libc::fexecve",
            "installed component",
            "checksum",
            "P2-8",
            1,
        ),
        // The shared model wrapper delegates to spawn_model_checked. Keep the retired
        // command rows at zero: a direct Command builder makes them fail. The
        // checked OS launch sites retain their own rows below and above.
        row(
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_confined_model_linux",
            "command",
            "host process",
            "admitted rights+checked directory+bound executable",
            "B3 S10",
            0,
        ),
        row(
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_confined_model",
            "command",
            "host process",
            "admitted rights+checked directory+bound executable",
            "B3 S10",
            0,
        ),
        // Keep the former direct launch at zero after the wrapper was removed.
        row(
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_confined_model_with_engine_bundle",
            "command",
            "host process",
            "admitted rights+checked directory+bound executable",
            "B3 S10",
            0,
        ),
        row(
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_path_allow_with",
            "confined start",
            "confined provider or key-free worker",
            "admitted rights+bound executable+OS confinement",
            "P2-8",
            1,
        ),
        // The launcher moves Command::new(launcher) out of
        // macos_command into macos_sandbox_command. Both the single-root
        // start and the path-allow start call that function. It clears the
        // environment and runs /usr/bin/sandbox-exec. It does not check the
        // executable bytes; the caller admits the binary first.
        row(
            "elastos-runtime/src/provider/os_entry.rs",
            "macos_sandbox_command",
            "command",
            "native provider",
            "none",
            "P2-8",
            1,
        ),
        // The launcher moves .spawn() out of macos_start into
        // macos_launch. macos_start still checks the storage directory and
        // builds the Seatbelt command. macos_launch sets the child's
        // descriptors and spawns that command. The spawn does not check the
        // executable bytes.
        row(
            "elastos-runtime/src/provider/os_entry.rs",
            "macos_launch",
            "spawn()",
            "native provider",
            "checked storage+Seatbelt profile",
            "P2-8",
            1,
        ),
        // macos_start checks the storage root identity and spec.executable via
        // verify_at_spawn, renders the Seatbelt plan from admitted rights, and
        // re-execs a private copy pinned to a fresh hash of current_exe() on
        // disk. The owner-pipe watcher has copy integrity, without a separately
        // trusted Runtime identity.
        row(
            "elastos-runtime/src/provider/child_macos.rs",
            "macos_start",
            "command",
            "Runtime watcher re-exec; no capsule bytes",
            "none",
            "B3 S10",
            1,
        ),
        row(
            "elastos-runtime/src/provider/child_macos.rs",
            "macos_start",
            "spawn()",
            "Runtime watcher re-exec; no capsule bytes",
            "none",
            "B3 S10",
            1,
        ),
        // The browser front is the running elastos program itself: the executing
        // inode on Linux, the file that matches the mapped image on macOS. Who
        // started Home checked those bytes.
        row(
            "elastos-server/src/api/browser_front.rs",
            "start",
            "command",
            "the running elastos program as browser front; no capsule bytes",
            "none",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/api/browser_front.rs",
            "start",
            "spawn()",
            "the running elastos program as browser front; no capsule bytes",
            "none",
            "P2-8",
            1,
        ),
        // The key keeper is the running elastos program itself too.
        row(
            "elastos-server/src/key_keeper/home.rs",
            "begin",
            "command",
            "the running elastos program as key keeper; no capsule bytes",
            "none",
            "P2-8",
            1,
        ),
        // The photo reader is the running elastos program too, by the same path.
        row(
            "elastos-server/src/photo_reader.rs",
            "start",
            "command",
            "the running elastos program as photo reader; no capsule bytes",
            "none",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/key_keeper/home.rs",
            "begin",
            "spawn()",
            "the running elastos program as key keeper; no capsule bytes",
            "none",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/photo_reader.rs",
            "start",
            "spawn()",
            "the running elastos program as photo reader; no capsule bytes",
            "none",
            "P2-8",
            1,
        ),
        // The re-execed elastos watcher installs its own Seatbelt profile and
        // execs /usr/bin/sandbox-exec with the Seatbelt plan and verified
        // CheckedExecutable copy built by macos_start. watch itself does not
        // verify the executable bytes.
        row(
            "elastos-runtime/src/provider/child_macos.rs",
            "watch",
            "command",
            "confined provider",
            "none",
            "B3 S10",
            1,
        ),
        row(
            "elastos-server/src/agent_admission.rs",
            "verify_agent_host",
            "release capsule",
            "release capsule",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/api/browser_capsules.rs",
            "serve_browser_capsule_asset",
            "browser capsule admission",
            "browser asset",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/api/gateway_home_runtime.rs",
            "ensure_home_target_package",
            "Home install",
            "Home app",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/api/gateway_server.rs",
            "detect_advertisable_ips",
            "command",
            "host process",
            "fixed OS-tool: absolute path, no search",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/connection_module_file.rs",
            "signed_by",
            "command",
            "host process",
            "fixed OS-tool: absolute path, no search",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/computer_sleep.rs",
            "ask_macos",
            "command",
            "host process",
            "fixed OS-tool: absolute path, no search",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/computer_sleep.rs",
            "caffeinate",
            "command",
            "host process",
            "fixed OS-tool: absolute path, no search",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/computer_sleep.rs",
            "systemd_inhibit",
            "command",
            "host process",
            "fixed OS-tool: absolute path, no search",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/computer_sleep.rs",
            "until_the_line_is_cut",
            "command",
            "host process",
            "fixed OS-tool: absolute path, no search",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/computer_sleep.rs",
            "start",
            "spawn()",
            "host process",
            "fixed OS-tool: absolute path, no search",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/api/viewer_gateway.rs",
            "read_bound_content",
            "browser capsule admission",
            "viewer content",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/api/viewer_gateway.rs",
            "admit_bound_content_capsule",
            "browser capsule admission",
            "viewer content storage",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        // `elastos service build` runs cargo from PATH, as the app build does.
        row(
            "elastos-server/src/service_kit.rs",
            "build",
            "command",
            "host process",
            "none",
            "P2-8",
            1,
        ),
        // `elastos build-capsule` runs cargo from PATH without byte admission.
        row(
            "elastos-server/src/build_cmd.rs",
            "cargo",
            "command",
            "host process",
            "none",
            "P2-8",
            1,
        ),
        // The same command asks rustc for its sysroot, also from PATH.
        row(
            "elastos-server/src/build_cmd.rs",
            "rustc_sysroot",
            "command",
            "host process",
            "none",
            "P2-8",
            1,
        ),
        // Hermetic build runs docker or podman from PATH. Inspect checks the
        // image digest; neither call admits the runtime binary.
        row(
            "elastos-server/src/build_cmd/hermetic.rs",
            "inspect",
            "command",
            "host process",
            "none",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/build_cmd/hermetic.rs",
            "run_hermetic_cargo",
            "command",
            "host process",
            "none",
            "P2-8",
            1,
        ),
        // A build of a program in C asks for clang and rustc from PATH, and runs
        // clang and that rustc's rust-lld. c.lock compares what they made with an
        // earlier build; nothing admits the programs themselves.
        row(
            "elastos-server/src/c_apps.rs",
            "plain_command",
            "command",
            "host process",
            "none",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/carrier_service.rs",
            "send_raw_blocking",
            "spawn()",
            "host process",
            "checksum",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/carrier_service.rs",
            "spawn",
            "spawn()",
            "host process",
            "checksum",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/carrier_service.rs",
            "spawn",
            "release capsule",
            "host process",
            "CID+DID+closure",
            "P2-8",
            1,
        ),
        // Scaffold hints probe rustc and rustup from PATH without byte admission.
        row(
            "elastos-server/src/init.rs",
            "print_component_steps",
            "command",
            "host process",
            "none",
            "P2-8",
            2,
        ),
        // The Home of a person in a household, from its own signed release.
        row(
            "elastos-server/src/household.rs",
            "program",
            "command",
            "host process",
            "checksum",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/chat_cmd.rs",
            "return_to_home_if_requested",
            "command",
            "host process",
            own_command_checks(),
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/gateway_cmd.rs",
            "register_installed_ipfs_provider",
            "ProviderBridge::spawn_ipfs",
            "confined provider",
            "CID+DID+closure",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/home_cmd.rs",
            "run_action",
            "command",
            "host process",
            own_command_checks(),
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/home_cmd.rs",
            "run_capsule_action",
            "command",
            "host process",
            own_command_checks(),
            "P2-8",
            1,
        ),
        // verify_installed_component_start admits the signed home-cli folder.
        row(
            "elastos-server/src/main.rs",
            "get_content_registry_with_local_ipfs_backend",
            "ProviderBridge::spawn_ipfs",
            "confined provider",
            "CID+DID+closure",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/main.rs",
            "get_operator_ipfs_bridge",
            "ProviderBridge::spawn_ipfs",
            "confined provider",
            "CID+DID+closure",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/main.rs",
            "get_tunnel_bridge",
            "ProviderBridge::spawn_tunnel",
            "confined provider",
            "CID+DID",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/main.rs",
            "browser_openers",
            "command",
            "host process",
            "fixed OS-tool: absolute path, no search",
            "P2-8",
            4,
        ),
        row(
            "elastos-server/src/page_launch.rs",
            "start_and_fill",
            "bundle start",
            "WASM bundle",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/protected_content_config.rs",
            "provision_custody_node_with_installed_provider",
            "spawn()",
            "host process",
            "CID+DID",
            "CORE-1 S7",
            1,
        ),
        // Upstream 2.0.2 split the custody, protect and decrypt starts into
        // protected_content_runtime/custody.rs; the custody spawn is now
        // spawn_custody_provider, which both custody registrations call.
        row(
            "elastos-server/src/protected_content_runtime/custody.rs",
            "spawn_custody_provider",
            "ProviderBridge::spawn_custody",
            "confined provider",
            "CID+DID",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/protected_content_runtime/custody.rs",
            "register_protect_provider",
            "ProviderBridge::spawn_protect",
            "confined provider",
            "CID+DID",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/protected_content_runtime/custody.rs",
            "register_protected_content_decrypt_provider",
            "ProviderBridge::spawn_stdio",
            "native provider",
            "CID+DID",
            "CORE-1 S7",
            1,
        ),
        // Setup asks a media tool the owner supplied for its version, in a box
        // and before its bytes are recorded. Every later start is held to that
        // record.
        row(
            "elastos-server/src/protected_content_runtime/media_tool_start.rs",
            "run_version",
            "spawn()",
            "host process",
            "none",
            "P2-8",
            1,
        ),
        // Upstream 2.0.2's public metadata IPFS store starts its own
        // ipfs-provider from the checked, held executable.
        row(
            "elastos-server/src/public_ipfs_store.rs",
            "launch_public_provider",
            "ProviderBridge::spawn_ipfs",
            "confined provider",
            "CID+DID+closure",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/publish.rs",
            "run_publish_release",
            "command",
            "host process",
            "none",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/publish.rs",
            "run_signed_publication",
            "command",
            "host process",
            "none",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/publish.rs",
            "start",
            "spawn()",
            "host process",
            "checksum",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/publish.rs",
            "validate_publish_inputs",
            "command",
            "host process",
            "none",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/run_cmd.rs",
            "resolve_capsule_dir",
            "content import",
            "content import",
            "CID",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/provider_install.rs",
            "begin_stored_bundle",
            "bundle start",
            "WASM bundle",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/run_cmd.rs",
            "run_staged_component",
            "staged folder start",
            "WASM bundle",
            "CID+DID+closure",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/runtime.rs",
            "run_by_bundle_observed",
            "bundle start",
            "WASM bundle",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/runtime.rs",
            "run_signed_folder",
            "folder start",
            "folder capsule",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/runtime.rs",
            "run_admitted_wasm_folder",
            "folder start",
            "WASM folder",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/runtime.rs",
            "run_local_admitted_mode",
            "folder start",
            "folder capsule",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/runtime.rs",
            "run_local_with_signer",
            "folder start",
            "folder capsule",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/runtime.rs",
            "load_dev_unsigned_component",
            "component.load_admitted",
            "WASM component; dev-only explicit opt-in (dev_mode = true)",
            "none",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/runtime.rs",
            "run_signer",
            "component.load_admitted",
            "WASM component; admitted release closure or signed local root",
            "CID+DID+closure",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/runtime.rs",
            "run_signer",
            "provider.load",
            "capsule compute",
            "CID+DID+closure",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/runtime.rs",
            "start_by_bundle",
            "component.load_admitted",
            "WASM component",
            "CID+DID+closure",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/runtime.rs",
            "start_by_bundle",
            "component.load_admitted_sealed",
            "WASM component",
            "CID+DID+closure",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/runtime.rs",
            "start_resident_by_bundle_observed",
            "component.load_admitted",
            "WASM component",
            "CID+DID+closure",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/runtime.rs",
            "start_loaded",
            "provider.start",
            "capsule compute",
            "CID+DID+closure",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/runtime.rs",
            "start_local_with_signer",
            "folder start",
            "folder capsule",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/runtime.rs",
            "verify_capsule_signature",
            "release capsule",
            "release capsule",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/runtime.rs",
            "watch_activation",
            "component.start_resident",
            "WASM component",
            "none",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/runtime_control.rs",
            "current_process_child_pids",
            "command",
            "host process",
            "fixed OS-tool: absolute path, no search",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/runtime_control.rs",
            "managed_runtime_command",
            "command",
            "host process",
            managed_runtime_checks(),
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/runtime_control.rs",
            "ensure_managed_runtime",
            "spawn()",
            "host process",
            managed_runtime_checks(),
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/runtime_control.rs",
            "process_env_contains_runtime_kind",
            "command",
            "host process",
            "fixed OS-tool: absolute path, no search",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/serve_cmd.rs",
            "run_serve",
            "content import",
            "content import",
            "CID",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/serve_cmd.rs",
            "load_serve_microvm",
            "provider.load",
            "MicroVM folder",
            "CID+DID+closure",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/serve_cmd.rs",
            "run_serve",
            "vm_provider.start",
            "MicroVM folder",
            "CID+DID+closure",
            "P2-8",
            1,
        ),
        // Availability is a signed host executable with no capsule metadata.
        row(
            "elastos-server/src/server_infra.rs",
            "register_availability_provider_plane",
            "ProviderBridge::spawn_availability",
            "confined provider",
            "CID+DID",
            "CORE-1 S7",
            1,
        ),
        // AdmittedProvider::admit_path admits the signed chain capsule.
        row(
            "elastos-server/src/server_infra.rs",
            "register_chain_provider_plane",
            "ProviderBridge::spawn",
            "native provider",
            "CID+DID+closure",
            "CORE-1 S7",
            1,
        ),
        // checked_native_provider_with_data_dir admits the signed IPFS capsule.
        row(
            "elastos-server/src/server_infra.rs",
            "register_ipfs_provider_plane_with_role",
            "ProviderBridge::spawn_ipfs",
            "confined provider",
            "CID+DID+closure",
            "CORE-1 S7",
            1,
        ),
        // Upstream 2.0.2 removed the four legacy drm, rights, key and decrypt
        // starts from this function (12 -> 8). Exit, the browser engine and the
        // other boxed programs have their own rows. The native resolver and
        // checked_native_provider_with_data_dir require signed rows. Capsule
        // members also check closure. Media is a host-only release row.
        // Linux and macOS share one confined model launch.
        row(
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            "ProviderBridge::spawn",
            "native provider; closure for capsule members",
            "CID+DID",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            "ProviderBridge::spawn_content_block_graph",
            "confined provider",
            "CID+DID",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/server_infra.rs",
            "register_installed_home_media",
            "ProviderBridge::spawn_media",
            "confined provider",
            "CID+DID",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            "ProviderBridge::spawn_exit",
            "confined provider",
            "CID+DID",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            "ProviderBridge::spawn_browser_engine",
            "confined provider",
            "CID+DID",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            "ProviderBridge::spawn_webspace",
            "confined provider",
            "CID+DID",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            "ProviderBridge::spawn_stdio",
            "confined provider",
            "CID+DID",
            "CORE-1 S7",
            1,
        ),
        // Unix calls spawn_path_allow. Windows calls ProviderBridge::spawn.
        // The scanner labels both ProviderBridge::spawn, because
        // spawn_path_allow starts with that prefix. The start census already
        // counts these two arms. Localhost's file-key bringup calls this
        // helper from apply, so apply has no spawn of its own.
        row(
            "elastos-server/src/server_infra.rs",
            "spawn_allow_listed_provider",
            "ProviderBridge::spawn",
            "native provider",
            "CID+DID+closure",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/server_infra.rs",
            "spawn_allow_listed_provider",
            "ProviderBridge::spawn_stdio",
            "native provider",
            "CID+DID+closure",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/server_infra.rs",
            "spawn_did_provider",
            confined_spawn.clone(),
            "native provider",
            "CID+DID+closure",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/server_infra.rs",
            "spawn_wallet_provider",
            confined_spawn,
            "native provider",
            "CID+DID+closure",
            "CORE-1 S7",
            1,
        ),
        // `elastos custody host init` starts this same program again as `setup`.
        row(
            "elastos-server/src/custody_cmd.rs",
            "install_host_components",
            "command",
            "host process",
            own_command_checks(),
            "P2-8",
            1,
        ),
        // The local Exit helper starts through the confined helper plan.
        // Its checked executable is named by the route needles below.
        row(
            "elastos-server/src/setup.rs",
            "ensure_browser_vm_image_in_context_for_platform",
            "component install",
            "signed release image or source Home dev-pinned image",
            "CID+DID",
            "P2-2",
            2,
        ),
        row(
            "elastos-server/src/setup.rs",
            "ensure_capsule_component_for_home_launch",
            "component install",
            "release component",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/setup.rs",
            "ensure_component_capsule_metadata",
            "component install",
            "release component",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/setup.rs",
            "prepare_selected_component_prerequisites",
            "component install",
            "release component",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/setup.rs",
            "probe_arm64_model_engine",
            "spawn()",
            "host process",
            "checksum",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/setup.rs",
            "refresh_support",
            "component install",
            "release component",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/setup.rs",
            "run_with_data_dir",
            "component install",
            "release component",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/setup/browser_config.rs",
            "ensure_host_components",
            "component install",
            "release component",
            "CID+DID",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/setup/browser_config.rs",
            "generate_with_migration",
            "spawn()",
            "host process",
            "checksum",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/setup/browser_config.rs",
            "probe_native_host",
            "spawn()",
            "host process",
            "checksum",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/setup/browser_linux.rs",
            "enable",
            "command",
            "host process",
            "none",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/setup/browser_linux.rs",
            "run_host_command",
            "command",
            "host process",
            "none",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/setup/browser_linux.rs",
            "run_host_command",
            "spawn()",
            "host process",
            "none",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/share_cmd.rs",
            "materialize_share_preview",
            "content import",
            "content import",
            "CID",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/site_cmd.rs",
            "get_site_bridge",
            "ProviderBridge::spawn_site",
            "confined provider",
            "CID+DID",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/site_cmd.rs",
            "get_tunnel_bridge",
            "ProviderBridge::spawn_tunnel",
            "confined provider",
            "CID+DID",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/stage_cmd.rs",
            "run_staged_folder_expected",
            "bundle start",
            "WASM bundle",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/stage_cmd.rs",
            "stage_bundle",
            "signed stage",
            "bundle stage",
            "CID+DID+closure",
            "P2-2",
            1,
        ),
        row(
            "elastos-server/src/supervisor.rs",
            "handle_request",
            "launch_capsule",
            "VM capsule; signed release closure",
            "CID+DID+closure",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/supervisor.rs",
            "launch_capsule",
            "vm.start",
            "VM capsule; signed release closure",
            "CID+DID+closure",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/update.rs",
            "verify_installed_binary_version",
            "spawn()",
            "host process",
            "checksum",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/update_controller.rs",
            "command",
            "command",
            "host process",
            "checksum",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/first_update.rs",
            "start_keeper",
            "command",
            "host process",
            "checksum",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/first_update.rs",
            "start_keeper",
            "spawn()",
            "host process",
            "checksum",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/update_controller/beside.rs",
            "finish_cut_update",
            "command",
            "host process",
            "checksum",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/update_controller.rs",
            "exec_controller",
            "command",
            "host process",
            "checksum",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/update_controller.rs",
            "restart_home_host_after_archive_repair",
            "command",
            "host process",
            "checksum",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/update_controller/child.rs",
            "spawn_inner",
            "spawn()",
            "host process",
            "checksum",
            "P2-8",
            1,
        ),
        row(
            "elastos-server/src/webspace_cmd.rs",
            "spawn_webspace_bridge",
            "ProviderBridge::spawn_webspace",
            "confined provider",
            "CID+DID+closure",
            "CORE-1 S7",
            1,
        ),
        row(
            "elastos-server/src/main.rs",
            "run_command",
            "release install",
            "release executable",
            "CID+DID",
            "P2-8",
            1,
        ),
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
        listed.push(row(
            file,
            function,
            "native release start",
            "release component; closure for capsule members",
            "CID+DID+closure",
            "CORE-1 S7",
            1,
        ));
    }
    for command in source::vm_host_tools::COMMANDS {
        listed.push(row(
            command.file,
            command.function,
            command.label,
            "host process",
            if command.function == "backend_command" {
                "none"
            } else if command.os_path.is_empty() {
                "checksum"
            } else {
                "fixed OS-tool: absolute path, no search"
            },
            "P2-8",
            1,
        ));
    }
    listed.push(row(
        "elastos-crosvm/src/provider.rs",
        "start",
        "vm.start",
        "VM host launch",
        "checksum",
        "P2-8",
        1,
    ));
    listed.push(row(
        "elastos-crosvm/src/vm.rs",
        "start",
        "spawn()",
        "host process",
        "checksum",
        "P2-8",
        1,
    ));
    listed.push(row(
        "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        "spawn_gated",
        "spawn()",
        "host process",
        "none",
        "P2-8",
        1,
    ));
    listed.push(row(
        "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        "run",
        "start_provider.start",
        "VM host launch after rootfs identity and kernel/initrd SHA-256 preflight and verified copies",
        "none",
        "P2-8",
        1,
    ));
    listed.push(row(
        "elastos-vz/src/provider.rs",
        "start",
        "vm.start",
        "VM host launch",
        "none",
        "P2-8",
        1,
    ));
    listed
}

/// The spawn census supplies all process starts and compute-provider calls.
/// Add content, Home, install and release entries that can reach such starts.
fn found(sources: &BTreeMap<String, String>) -> BTreeMap<(String, String, String), usize> {
    let mut found = BTreeMap::new();
    for (file, text) in sources {
        for site in source::sites(file, text) {
            if site.label == "register_capsule" {
                continue;
            }
            *found
                .entry((site.file, site.function, site.label))
                .or_default() += 1;
        }
        let code = source::code_only(text);
        // Joined at run time, so this file never holds the literal call that
        // bundle_start_tests counts across the server sources.
        let bundle_start = [".start_by", "_bundle("].concat();
        let bundle_run = [".run_by", "_bundle("].concat();
        let staged_folder = ["::run_staged", "_folder("].concat();
        let staged_folder_expected = ["::run_staged", "_folder_expected("].concat();
        for (label, needle) in [
            ("command", "Command::new("),
            ("confined start", "super::os_entry::start_path_allow("),
            ("content import", "prepare_capsule_from_content_provider("),
            (
                "content import",
                "elastos_server::content::materialize_capsule_for_preview(",
            ),
            ("bundle start", bundle_start.as_str()),
            ("bundle start", bundle_run.as_str()),
            ("staged folder start", staged_folder.as_str()),
            ("staged folder start", staged_folder_expected.as_str()),
            ("folder start", ".run_signer("),
            ("Home install", "ensure_capsule_component_for_home_launch("),
            ("browser capsule admission", "admit_browser_capsule_folder("),
            ("browser capsule admission", "admit_browser_capsule_page("),
            ("release capsule", "verify_installed_release_capsule("),
            ("native release start", "admit_installed_native_component("),
            ("component install", "download_component("),
            ("signed stage", "stage_bundle_observed("),
            ("release install", "install_release("),
        ] {
            if label == "command" && source::vm_host_tools::is_host_file(file) {
                continue;
            }
            for (at, _) in code.match_indices(needle) {
                // A declaration names an entry, but is not a call. The calls
                // and the generic process/compute sites bind its row below.
                let line = code[..at].rsplit('\n').next().unwrap_or("");
                if line.trim_end().ends_with("fn") {
                    continue;
                }
                let function = source::enclosing_fn(&code, at);
                *found
                    .entry((file.clone(), function, label.to_string()))
                    .or_default() += 1;
            }
        }
    }
    found
}

#[test]
fn every_executable_loader_has_an_authority_row() {
    let mut sources = source::production_sources();
    if let Some(scratch) = std::env::var_os("LOADER_CENSUS_SCRATCH_RUNTIME") {
        sources.insert(
            "elastos-server/src/runtime.rs".to_string(),
            source::without_test_items(
                &fs::read_to_string(scratch).expect("scratch runtime source"),
            ),
        );
    }
    let found = found(&sources);
    let mut listed = BTreeSet::new();
    for row in rows().into_iter().chain(retired_shell_rows()) {
        assert!(matches!(
            row.check_id,
            "P2-2" | "P2-8" | "B3 S10" | "P2-10 S4" | "CORE-1 S7"
        ));
        assert!(matches!(
            row.checks,
            "fixed OS-tool: absolute path, no search"
                | "CID+DID+closure"
                | "CID+DID"
                | "CID"
                | "DID"
                | "checksum"
                | "installed release no-follow file admission is unsupported on Windows; No trusted source configured on a source Home"
                | "managed Runtime process ownership is unsupported on Windows"
                | "admitted binary+OS gate+confined storage"
                | "checked storage+Seatbelt profile"
                | "none"
                | "admitted Runtime or OS-owned shell"
                | "protected resolved path+held descriptor"
                | "admitted rights+checked directory+bound executable"
                | "admitted rights+bound executable+OS confinement"
                | "signed bundle+exact signed install grant+bound executable"
                | "signed bundle+closure+exact signed install grant+bound executable"
        ));
        assert!(!row.kind.is_empty());
        let key = (row.file.to_string(), row.function.to_string(), row.call);
        assert!(listed.insert(key.clone()), "duplicate loader row: {key:?}");
        assert_eq!(
            found.get(&key).copied().unwrap_or(0),
            row.count,
            "stale loader row: {key:?}"
        );
    }
    let missing: Vec<_> = found
        .iter()
        .filter(|(key, _)| !listed.contains(*key))
        .collect();
    assert!(missing.is_empty(), "unlisted loaders: {missing:#?}");
}
mod shared_admission;
mod trust_columns;

#[test]
fn native_provider_spawn_routes_keep_the_checked_executable() {
    let sources = source::production_sources();
    for (file, function, needle) in [
        (
            "elastos-provider-fence/src/stdio/linux.rs",
            "build",
            "root.directory.as_raw_fd()",
        ),
        (
            "elastos-provider-fence/src/stdio.rs",
            "open",
            "libc::openat(parent, component.as_ptr(), FLAGS | libc::O_RDONLY)",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_stdio",
            "Self::spawn_planned(binary_path, config, FencePlan::StdioOnly, false).await",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_webspace",
            "let home = std::fs::canonicalize(&config.base_path)",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_webspace",
            "config.base_path = home.to_str().ok_or_else(refusal)?.to_owned()",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_webspace",
            "Self::spawn_planned(binary_path, config, FencePlan::WebSpace(home), false).await",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_exit",
            "Self::spawn_planned(binary_path, config, plan, false).await",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_ipfs",
            "Self::spawn_planned(binary_path, config, plan, false).await",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_browser_engine",
            "Self::spawn_planned(binary_path, config, plan, true).await",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_content_block_graph",
            "Self::spawn_planned(binary_path, config, plan, false).await",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_media",
            "Self::spawn_planned(binary_path, config, plan, false).await",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_availability",
            "Self::spawn_planned(binary_path, config, plan, false).await",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_custody",
            "Self::spawn_planned(binary_path, config, plan, false).await",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_protect",
            "Self::spawn_planned(binary_path, config, plan, false).await",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_tunnel",
            "Self::spawn_planned(binary_path, config, plan, false).await",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_site",
            "Self::spawn_planned(binary_path, config, plan, false).await",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_planned",
            "BridgeCommand::Provider(plan)",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_command",
            "command.prepare(prepared.exec_path())?",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_command",
            "prepared.configure_command(&mut command)",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_confined_model",
            "Self::spawn_model_checked(binary, config).await",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_model_checked",
            "super::child::start(super::child::ChildSpec {",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_model_checked",
            "let executable = binary.duplicate();",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_model_checked",
            "tokio::task::spawn_blocking(",
        ),
        (
            "elastos-runtime/src/provider/child.rs",
            "start",
            "os_entry::start_generic_child(spec)?",
        ),
        (
            "elastos-runtime/src/provider/os_entry.rs",
            "start_generic_child",
            "failure_record::start_generic(spec)",
        ),
        (
            "elastos-runtime/src/provider/os_entry.rs",
            "start_generic_child",
            "super::child::macos_start(spec)",
        ),
        (
            "elastos-runtime/src/provider/failure_record.rs",
            "start_generic",
            "preexec_installer::prepare_model(&admitted, inputs, verified.exec_path())",
        ),
        (
            "elastos-runtime/src/provider/failure_record.rs",
            "start_generic",
            "verify_at_spawn()",
        ),
        (
            "elastos-runtime/src/provider/child_macos.rs",
            "macos_start",
            "spec.executable.verify_at_spawn()?",
        ),
        (
            "elastos-runtime/src/provider/failure_record.rs",
            "start",
            "with_launch_fd(_hold_verified.fd(), ||",
        ),
        (
            "elastos-runtime/src/provider/failure_record.rs",
            "launch",
            ".verify_at_spawn()\n            .map_err(LaunchError::BeforeFork)",
        ),
        (
            "elastos-runtime/src/provider/failure_record.rs",
            "launch",
            "libc::fexecve(executable_fd, argv.as_ptr(), envp.as_ptr())",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_path_allow_with",
            "super::os_entry::admit_path_allow(component_key, authority)",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_path_allow_with",
            "super::os_entry::prepare_executable(binary_path)",
        ),
        (
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_path_allow_with",
            "super::os_entry::start_path_allow(admission, binary_path, prepared, data_dir, stdio)",
        ),
        (
            "elastos-runtime/src/provider/os_entry.rs",
            "prepare_executable",
            "executable.verify_at_spawn_blocking().await",
        ),
        (
            "elastos-runtime/src/provider/os_entry.rs",
            "start_path_allow",
            "let verified = prepared;",
        ),
        (
            "elastos-runtime/src/provider/os_entry.rs",
            "start_path_allow",
            "failure_record::with_launch_fd(verified.fd(), ||",
        ),
        (
            "elastos-runtime/src/provider/os_entry.rs",
            "worker_launcher",
            "failure_record::with_launch_fd(request.verified.fd(), ||",
        ),
        (
            "elastos-runtime/src/provider/os_entry.rs",
            "start_path_allow",
            "launch_macos_path_allow(&confinement, &plan, prepared, data_dir, stdio, matches!(provider, RuntimeProviderId::Worker),)",
        ),
        (
            "elastos-runtime/src/provider/os_entry.rs",
            "launch_macos_path_allow",
            "std::fs::canonicalize(prepared.exec_path())",
        ),
        (
            "elastos-runtime/src/provider/os_entry.rs",
            "launch_macos_path_allow",
            "macos_launch(command, stdio, prepared, omitted_libraries, worker)",
        ),
        (
            "elastos-server/src/binaries.rs",
            "checked_native_provider_with_data_dir",
            "verify_installed_component_start(",
        ),
        (
            "elastos-server/src/binaries.rs",
            "checked_executable",
            "verify_installed_component_start(",
        ),
        (
            "elastos-server/src/binaries.rs",
            "checked_executable",
            "signed_checksum()",
        ),
        // A hosted plane admits against the Home it serves, never the
        // default Home.
        (
            "elastos-server/src/server_infra.rs",
            "register_ipfs_provider_plane_with_role",
            "checked_native_provider_with_data_dir(data_dir, binary_path)",
        ),
        (
            "elastos-server/src/server_infra.rs",
            "register_availability_provider_plane",
            "checked_native_provider_with_data_dir(data_dir, binary_path)",
        ),
        (
            "elastos-server/src/server_infra.rs",
            "register_chain_provider_plane",
            "admit_path(data_dir, \"chain-provider\", binary_path)",
        ),
        (
            "elastos-server/src/server_infra.rs",
            "register_chain_provider_plane",
            "checked_executable(data_dir)",
        ),
        (
            "elastos-server/src/protected_content_runtime/custody.rs",
            "spawn_custody_provider",
            "checked_native_provider_with_data_dir(data_dir, binary_path)",
        ),
        (
            "elastos-server/src/public_ipfs_store.rs",
            "launch_public_provider",
            "checked_native_provider_with_data_dir(data_dir, &binary)",
        ),
        // Both local Exit helpers start from a checked, held executable: the
        // digest is checked again at spawn and the child runs those bytes.
        (
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            "let executable = checked_native_provider_with_data_dir(&data_dir, &path); match spawn_browser_local_exit(&executable, &local_exit_config, &data_dir)",
        ),
        (
            "elastos-server/src/server_infra.rs",
            "spawn_browser_local_exit",
            "confined_browser_local_exit(executable, config, &relay_path)?",
        ),
        (
            "elastos-server/src/server_infra.rs",
            "confined_browser_local_exit",
            "helper_plan::start(&plan, executable)",
        ),
        (
            "elastos-server/src/server_infra.rs",
            "confined_browser_local_exit",
            "ELASTOS_BROWSER_LOCAL_EXIT_PARENT_EOF",
        ),
        (
            "elastos-runtime/src/provider/checked_executable.rs",
            "verify_at_spawn_blocking",
            ".verify_at_spawn()",
        ),
        (
            "elastos-runtime/src/provider/checked_executable.rs",
            "verify_at_spawn_blocking",
            "tokio::task::spawn_blocking(",
        ),
    ] {
        let text = &sources[file];
        let code = source::code_only(text);
        // Match the complete call across rustfmt changes, then use the original
        // byte offset to bind the call to its owning production function.
        let offsets: Vec<_> = text.bytes().enumerate()
            .filter_map(|(at, byte)| (!byte.is_ascii_whitespace()).then_some(at)).collect();
        let compact = String::from_utf8(offsets.iter().map(|&at| text.as_bytes()[at]).collect()).unwrap();
        let needle: String = needle.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(
            compact.match_indices(&needle)
                .any(|(at, _)| source::enclosing_fn(&code, offsets[at]) == function),
            "checked executable route missing: {file}::{function} -> {needle}"
        );
    }
}

fn decl_prefix(prefix: &str) -> bool {
    prefix.split_whitespace().all(|word| {
        word.starts_with("pub")
            || matches!(word, "async" | "unsafe" | "const" | "extern" | "default")
    })
}

fn brace_body(code: &str, from: usize) -> Option<String> {
    let bytes = code.as_bytes();
    let mut depth = 0i32;
    let mut i = from;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"->") {
            i += 2;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'<' => depth += 1,
            b')' | b']' | b'>' if depth > 0 => depth -= 1,
            // A signature that ends in `;` has no body. The `{` of the next
            // item is that item's body. A `;` inside `()` or `[]` (an array
            // length) is not the end of the signature.
            b';' if depth == 0 => return None,
            b'{' if depth == 0 => {
                let open = i;
                let mut braces = 0usize;
                for (at, byte) in bytes[open..].iter().enumerate() {
                    match byte {
                        b'{' => braces += 1,
                        b'}' => {
                            braces -= 1;
                            if braces == 0 {
                                return Some(code[open..=open + at].to_string());
                            }
                        }
                        _ => {}
                    }
                }
                return None;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Production functions, by name. A name that two files define stays a list,
/// and a caller follows it only when one definition is the one in reach.
fn function_index(sources: &BTreeMap<String, String>) -> BTreeMap<String, Vec<(String, String)>> {
    let mut index: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (file, text) in sources {
        if file == WINDOWS_WALK {
            continue;
        }
        let code = source::code_only(text);
        let bytes = code.as_bytes();
        let mut at = 0;
        while let Some(rel) = code[at..].find("fn ") {
            let fn_at = at + rel;
            let ident_before = fn_at > 0 && {
                let prev = bytes[fn_at - 1];
                prev.is_ascii_alphanumeric() || prev == b'_'
            };
            let line_start = code[..fn_at]
                .rfind('\n')
                .map(|index| index + 1)
                .unwrap_or(0);
            if !ident_before && decl_prefix(code[line_start..fn_at].trim()) {
                let name_at = fn_at + 3;
                let name_len = code[name_at..]
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(code.len() - name_at);
                if name_len > 0 {
                    if let Some(body) = brace_body(&code, name_at + name_len) {
                        index
                            .entry(code[name_at..name_at + name_len].to_string())
                            .or_default()
                            .push((file.clone(), body));
                    }
                }
            }
            at = fn_at + 3;
        }
    }
    index
}

fn calls(body: &str) -> Vec<String> {
    let bytes = body.as_bytes();
    let mut found = Vec::new();
    for (paren, _) in body.match_indices('(') {
        let mut end = paren;
        while end > 0 && bytes[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
        let mut start = end;
        while start > 0 && {
            let prev = bytes[start - 1];
            prev.is_ascii_alphanumeric() || prev == b'_'
        } {
            start -= 1;
        }
        if start < end {
            found.push(body[start..end].to_string());
        }
    }
    found
}

fn preferred_platform_body(name: &str, body: &str) -> bool {
    if name == "spawn_allow_listed_provider" {
        // The Unix arm admits capsule authority. The Windows bridge refuses.
        body.contains("ProviderBridge::spawn_path_allow(")
    } else {
        body.contains("extract_release_tarball(")
    }
}

fn choose<'a>(
    index: &'a BTreeMap<String, Vec<(String, String)>>,
    name: &str,
    file: &str,
) -> Option<&'a str> {
    let defs = index.get(name)?;
    let same: Vec<_> = defs
        .iter()
        .filter(|(def_file, _)| def_file == file)
        .collect();
    if same.len() == 1 {
        Some(same[0].1.as_str())
    } else if defs.len() == 1 {
        Some(defs[0].1.as_str())
    } else if same.len() > 1 {
        // Bind the platform arm that performs the install or start.
        same.iter()
            .find(|(_, body)| preferred_platform_body(name, body))
            .map(|(_, body)| body.as_str())
    } else {
        None
    }
}

fn reachable(
    index: &BTreeMap<String, Vec<(String, String)>>,
    file: &str,
    function: &str,
) -> String {
    let mut seen = BTreeSet::new();
    let mut queue = vec![(file.to_string(), function.to_string())];
    let mut text = String::new();
    while let Some((file, name)) = queue.pop() {
        if !seen.insert((file.clone(), name.clone())) {
            continue;
        }
        let Some(body) = choose(index, &name, &file) else {
            continue;
        };
        text.push_str(body);
        text.push('\n');
        let here = index.get(&name).and_then(|defs| {
            let same = defs
                .iter()
                .filter(|(def_file, _)| def_file == &file)
                .count();
            if same == 1 {
                Some(file.clone())
            } else if defs.len() == 1 {
                Some(defs[0].0.clone())
            } else if same > 1
                && defs.iter().any(|(def_file, body)| {
                    def_file == &file && preferred_platform_body(&name, body)
                })
            {
                Some(file.clone())
            } else {
                None
            }
        });
        let Some(def_file) = here else {
            continue;
        };
        for called in calls(body) {
            if choose(index, &called, &def_file).is_some() {
                queue.push((def_file.clone(), called));
            }
        }
    }
    text
}

const WINDOWS_WALK: &str = "elastos-bundle-identity/src/windows_walk.rs";

struct Bind {
    file: &'static str,
    function: &'static str,
    /// Census `row.call`, so two rows that share a function stay distinct
    /// binds (for example `start_by_bundle`'s two load calls). Empty when
    /// the bind is not a census row.
    call: String,
    needle: String,
}

/// Every bound row and the needle its code must still hold. A function name
/// of `""` is the whole file, which is how the Windows walk is bound. The
/// bound set is the install and launch paths this slice's checks cover:
/// closure starts that admit a pin, `run_signer`'s folder walk plus its
/// signature and slot-accept checks, the stage walk, and the Windows walk.
fn binds() -> Vec<Bind> {
    let mut binds = vec![Bind {
        file: "elastos-server/src/provider_install.rs",
        function: "start_approved_provider_bundle_within",
        call: String::new(),
        needle: "admit_pinned_closure(".to_owned(),
    }];
    binds.push(Bind {
        file: "elastos-server/src/provider_install.rs",
        function: "start_approved_provider_bundle_within",
        call: "release".to_owned(),
        needle: "admit_capsule(".to_owned(),
    });
    // Both serve paths still reach the release pins through provider setup.
    // Keep their admission checks even though their shell spawn counts are zero.
    for row in rows().into_iter().chain(retired_shell_rows()) {
        if row.check_id == "CORE-1 S7"
            || (row.checks == "CID+DID+closure"
                && row.function != "start_loaded"
                && !(row.function == "run_signer" && row.call == "component.load_admitted"))
        {
            let agent_host = ["verify_agent_host"];
            let release_artifact = [
                "ensure_home_target_package",
                "ensure_capsule_component_for_home_launch",
                "ensure_component_capsule_metadata",
                "prepare_selected_component_prerequisites",
                "refresh_support",
                "run_with_data_dir",
            ];
            let needle = if row.call == "native release start" {
                "admit_installed_native_component("
            } else if row.function == "spawn_allow_listed_provider" {
                "AdmittedProvider::admit("
            } else if row.check_id == "CORE-1 S7" {
                if row.checks == "CID+DID+closure"
                    || row.function == "setup_server_infrastructure_impl"
                {
                    "judge_installed_closure("
                } else {
                    "launch_pins_from_release("
                }
            } else if row.function == "serve_browser_capsule_asset" {
                "admit_browser_capsule_page("
            } else if row.call == "browser capsule admission" {
                "admit_browser_capsule_folder("
            } else if row.file == "elastos-server/src/supervisor.rs" {
                if row.function == "handle_request" {
                    ".launch_capsule("
                } else {
                    "admit_installed_release_capsule("
                }
            } else if row.function == "verify_capsule_signature"
                || (row.file == "elastos-server/src/carrier_service.rs" && row.function == "spawn")
            {
                "verify_installed_release_capsule("
            } else if row.function == "run_admitted_wasm_folder" {
                "FolderLaunchPolicy::ServeWasm("
            } else if row.function == "run_local_admitted_mode" {
                "verify_capsule_signature("
            } else if matches!(
                row.function,
                "run_signed_folder"
                    | "run_local_with_signer"
                    | "start_local_with_signer"
                    | "run_signer"
            ) {
                "admit_folder_with_signer("
            } else if matches!(row.function, "run_serve" | "load_serve_microvm") {
                ".admit_folder_with_signer("
            } else if row.function == "stage_bundle" {
                "close_staged_bundle("
            } else if agent_host.contains(&row.function) {
                "verify_bundle_closure("
            } else if release_artifact.contains(&row.function) {
                "verify_release_artifact_closure_async("
            } else {
                ".admit_closure_member(data_dir, &pinned"
            };
            binds.push(Bind {
                file: row.file,
                function: row.function,
                call: row.call.clone(),
                needle: needle.to_string(),
            });
        }
    }
    binds.push(Bind {
        file: "elastos-server/src/api/routes.rs",
        function: "launch_capsule",
        call: String::new(),
        needle: "close_walked_launch(".to_owned(),
    });
    for needle in [
        "admit_capsule(",
        "manifest_signed_by_release(",
        "CapsuleSource::HeldWalk(",
    ] {
        binds.push(Bind {
            file: "elastos-server/src/agent_admission.rs",
            function: "close_walked_launch",
            call: String::new(),
            needle: needle.to_owned(),
        });
    }
    for (function, needle) in [
        ("admit_browser_capsule_folder", "judge_installed_closure("),
        (
            "checked_installed_component_start",
            "checked_native_snapshot(",
        ),
        ("check_chain_restart", "checked_native_snapshot("),
        (
            "admit_installed_release_capsule",
            "judge_installed_closure(",
        ),
        (
            "verify_installed_launch_closure",
            "judge_installed_closure(",
        ),
        (
            "admit_installed_native_component",
            "judge_installed_closure(",
        ),
        (
            "admit_installed_native_component",
            "pins.resolve(name, true)",
        ),
        ("judge_staged_capsule", "judge_installed_closure("),
        ("verify_kept_release_closures", "judge_installed_closure("),
        ("judge_installed_closure", "admit_capsule("),
    ] {
        binds.push(Bind {
            file: "elastos-server/src/setup.rs",
            function,
            call: String::new(),
            needle: needle.to_string(),
        });
    }
    binds.push(Bind {
        file: "elastos-server/src/binaries.rs",
        function: "admit_with_bin_dir",
        call: String::new(),
        needle: "admit_installed_native_component(".into(),
    });
    for (file, function, needle) in [
        ("run_cmd.rs", "run_capsule", ".admit_folder_with_signer("),
        ("share_cmd.rs", "open_capsule_dir", "admitted_web_folders("),
        ("run_cmd.rs", "run_capsule", "admitted_web_folders("),
        (
            "main.rs",
            "admitted_web_folders",
            ".admit_folder_with_signer(",
        ),
        ("runtime.rs", "admit_folder_on_unix", "admit_capsule("),
    ] {
        let file = match file {
            "run_cmd.rs" => "elastos-server/src/run_cmd.rs",
            "share_cmd.rs" => "elastos-server/src/share_cmd.rs",
            "main.rs" => "elastos-server/src/main.rs",
            _ => "elastos-server/src/runtime.rs",
        };
        binds.push(Bind {
            file,
            function,
            call: String::new(),
            needle: needle.to_owned(),
        });
    }
    binds.push(Bind {
        file: "elastos-server/src/bundle_admission.rs",
        function: "close_staged_bundle",
        call: String::new(),
        needle: "admit_capsule(".to_string(),
    });
    for (file, function) in [
        (
            "elastos-server/src/setup.rs",
            "verify_installed_release_capsule",
        ),
        ("elastos-server/src/supervisor.rs", "launch_carrier_service"),
    ] {
        binds.push(Bind {
            file,
            function,
            call: String::new(),
            needle: "admit_installed_release_capsule(".to_string(),
        });
    }
    // Explicit Undo uses the release gate and the same capsule closure
    // check as refresh, before activating the rollback.
    for (file, function, needle) in [
        (
            "update.rs",
            "run_upgrade_with_restart",
            "CapsuleRecords::from_release(",
        ),
        (
            "update.rs",
            "run_upgrade_with_restart",
            "capsule_record::admit_release(",
        ),
        (
            "update.rs",
            "run_upgrade_with_restart",
            "setup::verify_rollback_support(",
        ),
        (
            "setup.rs",
            "verify_rollback_support",
            "verify_kept_closures_before_refresh(",
        ),
        (
            "setup.rs",
            "verify_kept_closures_before_refresh",
            "verify_kept_release_closures(",
        ),
    ] {
        binds.push(Bind {
            file: if file == "update.rs" {
                "elastos-server/src/update.rs"
            } else {
                "elastos-server/src/setup.rs"
            },
            function,
            call: String::new(),
            needle: needle.to_string(),
        });
    }
    // Folder walk, the unpinned-requirement name, the publisher DID check,
    // and the slot-accept check. The refusal text is a string, so code-only
    // blanks it; `requirement.name` is the value that refusal formats.
    for needle in [
        "walk_folder_start(",
        "requirement.name",
        "verify_capsule_signature(",
        "accept_folder_start(",
        "admit_capsule(",
    ] {
        binds.push(Bind {
            file: "elastos-server/src/runtime.rs",
            function: "run_signer",
            call: String::new(),
            needle: needle.to_string(),
        });
    }
    // Joined at run time, so this file never holds the text that
    // `the_server_walks_a_bundle_only_under_its_budget` scans the server for.
    let within = ["checked_bundle", "_within_reported("].concat();
    let within_reported = ["checked_bundle", "_within_reported("].concat();
    binds.push(Bind {
        file: "elastos-server/src/runtime.rs",
        function: "walk_folder_start",
        call: String::new(),
        needle: within,
    });
    for needle in [
        within_reported,
        "empty_folders".to_string(),
        "check_bundle_signature(".to_string(),
    ] {
        binds.push(Bind {
            file: "elastos-server/src/stage_cmd.rs",
            function: "stage_bundle",
            call: String::new(),
            needle,
        });
    }
    binds.push(Bind {
        file: WINDOWS_WALK,
        function: "",
        call: String::new(),
        needle: "tally.note_empty(".to_string(),
    });
    binds
}

fn binding_sources() -> BTreeMap<String, String> {
    let mut sources = source::production_sources();
    let windows = fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../elastos-bundle-identity/src/windows_walk.rs"),
    )
    .expect("windows walk")
    .replace("\r\n", "\n");
    sources.insert(WINDOWS_WALK.to_string(), windows);
    sources
}

/// One bind against its needle. Comments and strings are masked through
/// `function_index` / `code_only`, including in `windows_walk.rs`. A miss
/// panics naming this bind's file, function, call, and needle so a plant
/// can tell which bind refused.
fn check_bind(
    index: &BTreeMap<String, Vec<(String, String)>>,
    sources: &BTreeMap<String, String>,
    bind: &Bind,
) {
    let haystack = if bind.function.is_empty() {
        let text = sources
            .get(bind.file)
            .unwrap_or_else(|| panic!("missing {}", bind.file));
        source::code_only(text)
    } else {
        reachable(index, bind.file, bind.function)
    };
    assert!(
        haystack.contains(bind.needle.as_str()),
        "{}::{} [{}] does not contain {}",
        bind.file,
        bind.function,
        bind.call,
        bind.needle
    );
}

fn panic_text(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else {
        String::from("<non-string panic>")
    }
}

/// One check of every bound row against its needles. A miss panics.
fn bind_closure_and_stage(sources: &BTreeMap<String, String>) {
    let start_pin = ".admit_closure_member(data_dir, &pinned";
    let install_pin = "verify_bundle_closure(";
    let release_pin = "verify_release_artifact_closure_async(";
    let is_closure = |bind: &Bind| {
        matches!(
            bind.needle.as_str(),
            "verify_installed_release_capsule("
                | "admit_browser_capsule_folder("
                | "admit_browser_capsule_page("
                | "judge_installed_closure("
                | "admit_capsule("
                | "admit_installed_native_component("
                | "AdmittedProvider::admit("
                | "admit_installed_release_capsule("
                | ".launch_capsule("
                | "admit_pinned_closure("
        ) || bind.needle == start_pin
            || bind.needle == install_pin
            || bind.needle == release_pin
            || bind.needle == "close_staged_bundle("
    };
    let binds = binds();
    let closure = binds.iter().filter(|bind| is_closure(bind)).count();
    // Slice 7 leaves 50. G1a adds its two stored-bundle `admit_capsule` binds,
    // G2a the shared admission call of `run_signer` and G2b that of
    // `close_walked_launch`. `checked_host_tool` and
    // `installed_component_digest`, the pin of the app worker, add one each.
    // The boxes list five provider starts of the setup by name and the file
    // helper's start once per system; the Home CLI has one row in place of two.
    // The media helper starts from a function of its own, from a host-only row.
    assert_eq!(closure, 61, "a closure row was added or dropped");
    let closure_calls: BTreeSet<_> = binds
        .iter()
        .filter(|bind| is_closure(bind))
        .map(|bind| (bind.file, bind.function, bind.call.as_str()))
        .collect();
    assert_eq!(
        closure_calls.len(),
        61,
        "a closure bind dropped its call key: {closure_calls:?}"
    );
    assert_eq!(
        rows()
            .iter()
            .filter(|row| row.function == "run_signer" && row.checks == "CID+DID+closure")
            .count(),
        2
    );
    assert_eq!(
        rows()
            .iter()
            .filter(|row| row.function == "stage_bundle" && row.checks == "CID+DID+closure")
            .count(),
        1
    );
    assert_eq!(
        rows()
            .iter()
            .filter(|row| {
                row.function == "ensure_browser_vm_image_in_context_for_platform"
                    && row.checks == "CID+DID"
            })
            .count(),
        1,
        "the browser VM image is not on this slice's closure path"
    );
    let index = function_index(sources);
    for bind in &binds {
        check_bind(&index, sources, bind);
    }
    let signer = choose(&index, "run_signer", "elastos-server/src/runtime.rs").expect("run_signer");
    assert!(
        !signer.contains("admit_closure_member("),
        "run_signer now admits a pinned member; bind the row to that call"
    );
}

/// The closure rows reach the one pinned walk, and the stage row reaches the
/// report, the empty-folder name, and the signature check. `run_signer`
/// walks the folder, checks the publisher DID, accepts the slot, and names
/// the loose requirement; it does not admit a pin.
#[test]
fn closure_and_stage_rows_bind_to_their_checks() {
    bind_closure_and_stage(&binding_sources());
}

/// Each bound needle, removed from a copy of the source, makes that bind's
/// own check refuse. One plant per bind (not per unique needle), and the
/// panic must name that bind's file, function, call, and needle: a shared
/// pin needle still proves every closure row, and no plant shares another's
/// assertion. The text stays inside a comment, so a raw search would still
/// pass.
#[test]
fn each_bound_needle_stripped_from_a_copy_makes_the_binder_refuse() {
    let sources = binding_sources();
    let binds = binds();
    // The CLI adds 13 binds, the browser adds 3, native admission adds 29,
    // viewer storage adds 1, stored-bundle admission adds 2, component
    // admission adds 1, the agent route adds 3 and the chain replacement adds 2
    // and the programs a provider starts add 1 to the original 43.
    // The boxes add 7 rows and take away 2 plain commands.
    assert_eq!(
        binds.len(),
        104,
        "a bound row or needle was added or dropped"
    );
    for bind in &binds {
        let planted = sources
            .iter()
            .map(|(file, text)| {
                (
                    file.clone(),
                    text.replace(bind.needle.as_str(), &format!("/*{}*/", bind.needle)),
                )
            })
            .collect();
        let index = function_index(&planted);
        let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            check_bind(&index, &planted, bind);
        }));
        let Err(payload) = refused else {
            panic!(
                "binder still accepts after planting {}::{} [{}] needle {}",
                bind.file, bind.function, bind.call, bind.needle
            );
        };
        let msg = panic_text(payload);
        let call_marker = format!("[{}]", bind.call);
        assert!(
            msg.contains(bind.file)
                && msg.contains(bind.function)
                && msg.contains(&call_marker)
                && msg.contains(bind.needle.as_str()),
            "plant for {}::{} [{}] needle {} panicked as a different bind: {}",
            bind.file,
            bind.function,
            bind.call,
            bind.needle,
            msg
        );
    }
}

#[test]
fn a_bodiless_signature_does_not_take_the_next_body() {
    let mut sources = BTreeMap::new();
    sources.insert(
        "sample.rs".into(),
        [
            "trait T {",
            "    fn foo();",
            "    fn bar() {",
            "        bar_body()",
            "    }",
            "}",
            "fn array(x: [u8; 4]) {",
            "    array_body()",
            "}",
            "fn returned() -> [u8; 4] {",
            "    returned_body()",
            "}",
            "",
        ]
        .join("\n"),
    );
    let index = function_index(&sources);
    assert!(
        !index.contains_key("foo"),
        "a bodiless signature took a body"
    );
    assert!(index["bar"][0].1.contains("bar_body"));
    assert!(!index["bar"][0].1.contains("array_body"));
    assert!(index["array"][0].1.contains("array_body"));
    assert!(index["returned"][0].1.contains("returned_body"));
}

/// Each constructor is bound separately, including repeated debugfs/codesign calls.
fn check_vm_host_tools(sources: &BTreeMap<String, String>) {
    let commands = source::vm_host_tools::COMMANDS;
    assert_eq!(commands.len(), 18);
    let discovered: usize = sources
        .iter()
        .map(|(file, text)| source::vm_host_tools::sites(file, text).len())
        .sum();
    assert_eq!(discovered, 18, "VM host constructor count changed");
    for command in commands {
        let text = &sources[command.file];
        let at = vm_command_at(text, command.function, command.label);
        assert!(
            text[at..].starts_with(command.expression),
            "changed VM host command: {}::{} {}",
            command.file,
            command.function,
            command.label
        );
    }
    let index = function_index(sources);
    // The function index masks string literals. Check the production file's
    // original text so a bare-name path cannot disappear from this assertion.
    let stop = &sources["elastos-crosvm/src/vm.rs"];
    assert!(
        !stop.contains("Path::new(\"crosvm\")"),
        "crosvm stop regained a bare-name fallback"
    );
    let unix = "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs";
    for (function, argument) in [
        ("start", "program"),
        ("preflight_vz_launch", "turn_program"),
    ] {
        let body = choose(&index, function, unix).unwrap();
        assert!(
            body.contains(&format!("require_absolute_turn_program(&{argument})?")),
            "{function} lost its TURN absolute-path guard"
        );
    }
    let finder = choose(&index, "find_debugfs_bin", unix).unwrap();
    assert!(finder.contains(".map_err("));
    assert!(finder.contains("debugfs_bin_at(Path::new(&explicit))"));
    assert_eq!(
        finder.matches("Path::new(").count(),
        1,
        "debugfs finder gained another path"
    );
    for search in ["for ", "unwrap_or", "or_else", "[", "Command::"] {
        assert!(
            !finder.contains(search),
            "debugfs selection regained a fallback: {search}"
        );
    }
    let validate = choose(&index, "debugfs_bin_at", unix).unwrap();
    assert!(validate.contains("path.is_absolute()"));
    assert!(
        !validate.contains("Path::new("),
        "debugfs validator gained a fallback path"
    );
    assert!(validate.contains("metadata.permissions().mode() & 0o111"));
    let linux = "elastos-vz/src/bin/browser-vz-engine-supervisor/linux.rs";
    let text = &sources[linux];
    let code = source::code_only(text);
    for (function, path) in [
        (
            "setup_check",
            "let python = trusted_program(Path::new(\"/usr/bin/python3\"))?;",
        ),
        (
            "transport_for_mode",
            "trusted_program(Path::new(\"/usr/bin/bwrap\"))?",
        ),
    ] {
        assert!(
            text.match_indices(path)
                .any(|(at, _)| source::enclosing_fn(&code, at) == function),
            "fixed OS-tool path changed in {function}: {path}"
        );
    }
    let path = "trusted_program(Path::new(\"/usr/bin/bwrap\"))?";
    assert!(
        text.match_indices(path)
            .any(|(at, _)| source::enclosing_fn(&code, at) == "transport_for_mode"),
        "fixed bwrap OS-tool path changed"
    );
    let python = "trusted_program(Path::new(\"/usr/bin/python3\"))?";
    assert!(
        text.match_indices(python)
            .any(|(at, _)| source::enclosing_fn(&code, at) == "setup_check"),
        "fixed python3 OS-tool path changed"
    );
}

fn vm_command_at(text: &str, function: &str, label: &str) -> usize {
    let code = source::code_only(text);
    let ordinal: usize = label
        .strip_prefix("host command #")
        .unwrap()
        .parse()
        .unwrap();
    code.match_indices("Command::new(")
        .filter(|(at, _)| source::enclosing_fn(&code, *at) == function)
        .nth(ordinal - 1)
        .expect("missing VM host constructor")
        .0
}

#[test]
fn vm_host_tools_bind_all_eighteen_commands_and_fixed_paths() {
    check_vm_host_tools(&source::production_sources());
}

#[test]
fn vm_host_tools_refuse_each_bare_name_and_debugfs_fallback_plant() {
    let clean = source::production_sources();
    check_vm_host_tools(&clean);
    for command in source::vm_host_tools::COMMANDS {
        let mut planted = clean.clone();
        let text = planted.get_mut(command.file).unwrap();
        let at = vm_command_at(text, command.function, command.label);
        text.replace_range(
            at..at + command.expression.len(),
            "Command::new(\"bare-tool\")",
        );
        assert!(
            std::panic::catch_unwind(|| check_vm_host_tools(&planted)).is_err(),
            "bare-name plant passed: {}::{} {}",
            command.file,
            command.function,
            command.label
        );
    }
    let mut planted = clean.clone();
    let text = planted
        .get_mut("elastos-vz/src/bin/browser-vz-engine-supervisor/linux.rs")
        .unwrap();
    let fixed = "let python = trusted_program(Path::new(\"/usr/bin/python3\"))?;";
    assert_eq!(text.matches(fixed).count(), 1);
    *text = text.replace(fixed, "let python = \"python3\";");
    assert!(
        std::panic::catch_unwind(|| check_vm_host_tools(&planted)).is_err(),
        "setup_check Python PATH-lookup plant passed"
    );
    let mut planted = clean.clone();
    let text = planted.get_mut("elastos-crosvm/src/vm.rs").unwrap();
    let needle = "let mut command = tokio::process::Command::new(crosvm);";
    assert!(
        text.contains(needle),
        "crosvm fallback plant needs its production command"
    );
    *text = text.replace(
        needle,
        "let crosvm = self.crosvm_bin.as_deref().unwrap_or_else(|| std::path::Path::new(\"crosvm\")); let mut command = tokio::process::Command::new(crosvm);",
    );
    assert!(
        std::panic::catch_unwind(|| check_vm_host_tools(&planted)).is_err(),
        "crosvm fallback plant passed"
    );
    let file = "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs";
    for argument in ["program", "turn_program"] {
        let mut planted = clean.clone();
        let text = planted.get_mut(file).unwrap();
        let guard = format!("require_absolute_turn_program(&{argument})?;");
        assert!(text.contains(&guard));
        *text = text.replace(&guard, "");
        assert!(
            std::panic::catch_unwind(|| check_vm_host_tools(&planted)).is_err(),
            "removing the {argument} TURN guard passed"
        );
    }
    let linux = "elastos-vz/src/bin/browser-vz-engine-supervisor/linux.rs";
    let mut planted = clean.clone();
    let text = planted.get_mut(linux).unwrap();
    let fixed = "trusted_program(Path::new(\"/usr/bin/python3\"))?";
    assert!(
        text.contains(fixed),
        "python3 plant needs the fixed setup path"
    );
    *text = text.replace(fixed, "std::path::PathBuf::from(\"python3\")");
    assert!(
        std::panic::catch_unwind(|| check_vm_host_tools(&planted)).is_err(),
        "bare python3 plant passed"
    );
    for plant in [
        "for candidate in [\"/sbin/debugfs\", \"/usr/sbin/debugfs\"] { let _ = candidate; }",
        "let fallback = Path::new(\"/sbin/debugfs\");",
        "let fallback = [\"/sbin/debugfs\", \"/usr/sbin/debugfs\"];",
    ] {
        let mut planted = clean.clone();
        let text = planted.get_mut(file).unwrap();
        *text = text.replace(
            "fn find_debugfs_bin() -> Result<PathBuf, String> {",
            &format!("fn find_debugfs_bin() -> Result<PathBuf, String> {{ {plant}"),
        );
        assert!(
            std::panic::catch_unwind(|| check_vm_host_tools(&planted)).is_err(),
            "debugfs fallback plant passed"
        );
    }
}

// Each constructor has a local spawn check and an admission entrypoint. Repeated
// debugfs calls are counted separately, so dropping just one check also fails.
fn check_vm_helper_admission(sources: &BTreeMap<String, String>) {
    let index = function_index(sources);
    let vm = "elastos-crosvm/src/vm.rs";
    let linux = "elastos-vz/src/bin/browser-vz-engine-supervisor/linux.rs";
    let unix = "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs";
    for (file, function, admissions, spawns, binds) in [
        (vm, "start", 1, 1, 1),
        (vm, "stop", 1, 1, 1),
        (linux, "create_rootfs_overlay", 1, 1, 1),
        (linux, "setup_check", 1, 1, 0),
        (linux, "start", 1, 0, 0),
        (linux, "command", 0, 1, 1),
        (linux, "check_backend", 1, 1, 0),
        (unix, "start", 1, 0, 0),
        (unix, "start_checked", 0, 1, 1),
        (unix, "overlay_guest_selkies_control_service", 2, 2, 2),
        (unix, "overlay_guest_file", 2, 2, 2),
    ] {
        let body = choose(&index, function, file).expect("VM helper function");
        let code = source::code_only(body);
        for (needle, count) in [
            ("checked_host_executable(", admissions),
            (".verify_at_spawn()", spawns),
            (".bind_command(", binds),
        ] {
            assert_eq!(
                code.matches(needle).count(),
                count,
                "{file}::{function} {needle}"
            );
        }
    }
    for (file, function, handoff) in [
        (linux, "start", "self.start_checked("),
        (unix, "start", "Self::start_checked("),
        (linux, "start", "check_backend("),
        (linux, "run_owned_vm", "command(&vm, binary,"),
    ] {
        assert!(
            source::code_only(choose(&index, function, file).unwrap()).contains(handoff),
            "{file}::{function} lost checked handoff {handoff}"
        );
    }
}

#[test]
fn all_nine_vm_helper_commands_bind_admission_and_verified_bytes() {
    check_vm_helper_admission(&source::production_sources());
}

#[test]
fn each_vm_helper_admission_spawn_and_bind_removal_is_refused() {
    let clean = source::production_sources();
    for (file, text) in &clean {
        if !source::vm_host_tools::is_host_file(file) {
            continue;
        }
        let code = source::code_only(text);
        for needle in [
            "checked_host_executable(",
            ".verify_at_spawn()",
            ".bind_command(",
        ] {
            for (at, _) in code.match_indices(needle) {
                let mut planted = clean.clone();
                // Keep the needle in a comment; the binder must inspect code.
                planted
                    .get_mut(file)
                    .unwrap()
                    .replace_range(at..at + needle.len(), &format!("/*{needle}*/"));
                assert!(
                    std::panic::catch_unwind(|| check_vm_helper_admission(&planted)).is_err(),
                    "{file} at {at}: removed {needle} still passed"
                );
            }
        }
    }
}

#[test]
fn vm_host_tools_refuse_debugfs_validator_fixed_path_plant() {
    let mut planted = source::production_sources();
    let text = planted
        .get_mut("elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs")
        .unwrap();
    let original = "fn debugfs_bin_at(path: &Path) -> Result<PathBuf, String> {";
    assert!(text.contains(original));
    *text = text.replace(
        original,
        &format!("{original} let path = Path::new(\"/sbin/debugfs\");"),
    );
    assert!(std::panic::catch_unwind(|| check_vm_host_tools(&planted)).is_err());
}

/// Path of one crate file, relative to the `elastos/crates` directory.
fn mit_core_path(file: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(file)
}

/// Production text of one crate file, with test items, comments and strings
/// removed. A missing file is empty so the token check can run first. The
/// parent has no access gate file and fails on the gateway imports. The test
/// asserts every listed path exists only after that token check.
fn mit_core_production(file: &str) -> String {
    let path = mit_core_path(file);
    if !path.is_file() {
        return String::new();
    }
    let raw = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {file}: {err}"));
    source::code_only(&source::without_test_items(&raw))
}

/// MIT core files name no product rights adapter. The capsule prefix is built
/// from parts so this census file does not carry the brand it forbids.
#[test]
fn mit_core_names_no_product_rights_adapter() {
    let capsule_prefix = ["ELA", "CITY_"].concat();
    let forbidden = [
        capsule_prefix.as_str(),
        "AuthorityGateway",
        "elastos_protected_content",
    ];
    let files = [
        "elastos-server/src/runtime.rs",
        "elastos-server/src/bundle_admission.rs",
        "elastos-server/src/bundle_admission/resources.rs",
        "elastos-server/src/component.rs",
        "elastos-server/src/access_gate.rs",
        "elastos-server/src/api/gateway_provider_proxy.rs",
        "elastos-compute/src/providers/component.rs",
        "elastos-compute/src/providers/component/access.rs",
        "elastos-compute/src/providers/component/messages.rs",
        "elastos-common/src/manifest.rs",
        "elastos-common/src/pinned_manifest.rs",
        "elastos-common/src/access_proof.rs",
    ];
    let mut hits = Vec::new();
    for file in files {
        let text = mit_core_production(file);
        for token in forbidden {
            if text.contains(token) {
                hits.push(format!("{file} contains {token}"));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "MIT core production code names a product rights adapter: {hits:?}"
    );
    for file in files {
        assert!(
            mit_core_path(file).is_file(),
            "{file} is part of the MIT core list"
        );
    }
}

/// A program of the operating system is named by its full path, so the search
/// path of the person who starts Home selects none. The programs left here by
/// name are a developer's own tools, or another product's on their computer.
#[test]
fn programs_of_the_system_are_named_by_their_full_path() {
    let mut sources = source::sources_with(&["elastos-tls/src/lib.rs"]);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    for file in [
        "capsules/browser-engine-adapter/src/supervisor.rs",
        "capsules/ipfs-provider/src/main.rs",
    ] {
        let text = fs::read_to_string(root.join(file)).unwrap();
        let text = source::without_test_items(&text.replace("\r\n", "\n"));
        sources.insert(file.to_string(), text);
    }
    let needle = ["Command::", "new("].concat();
    let mut named = BTreeSet::new();
    let mut full = 0;
    for (file, text) in &sources {
        for (at, _) in text.match_indices(&needle) {
            let argument = text[at + needle.len()..].trim_start();
            let Some(name) = argument.strip_prefix('"') else {
                continue;
            };
            let name = name.split('"').next().unwrap();
            if name.starts_with('/') {
                full += 1;
            } else {
                named.insert((file.as_str(), name));
            }
        }
    }
    assert!(full >= 11, "the search found only {full} full paths");
    let expected = BTreeSet::from([
        (
            "capsules/browser-engine-adapter/src/supervisor.rs",
            "docker",
        ),
        ("capsules/ipfs-provider/src/main.rs", "taskkill"),
        ("capsules/ipfs-provider/src/main.rs", "tasklist"),
        ("elastos-server/src/build_cmd.rs", "cargo"),
        ("elastos-server/src/build_cmd.rs", "rustc"),
        ("elastos-server/src/init.rs", "rustc"),
        ("elastos-server/src/init.rs", "rustup"),
        ("elastos-server/src/publish.rs", "bash"),
        ("elastos-server/src/publish.rs", "python3"),
        ("elastos-server/src/service_kit.rs", "cargo"),
    ]);
    assert_eq!(named, expected);
}
