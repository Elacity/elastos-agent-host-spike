//! Every native program starts through a confinement plan.
//!
//! This reads the production text of the Runtime, the server, the box itself,
//! the virtual machine crates and every provider capsule and tool, and finds
//! each place that builds a process. A place is either the box's own launcher
//! or listed below with what it is instead of an ElastOS helper. A new
//! or a moved start has to be listed before this test passes.

use super::{children, code_only, enclosing_fn, production_sources, without_test_items};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Applies the box; everything it starts is inside one.
const BOX: &str = "the box launcher";
/// The ElastOS program starting itself, not a helper.
const OWN: &str = "the ElastOS program itself";
/// A fixed tool of the operating system. It is not shipped by ElastOS.
const SYSTEM: &str = "operating system tool";
/// A developer or publisher ran this command and its tools by hand.
const DEVELOPER: &str = "developer or publisher command";
/// The ElastOS program itself. It shuts itself in before it reads the first byte
/// of a browser, and Home does not start without that.
const FRONT: &str = "the browser front in its own box";
/// The ElastOS program itself. It shuts itself in before it reads the first byte
/// of its work.
const SHUT: &str = "the ElastOS program itself in its own box";
/// The parent is a boxed provider, and a child cannot leave its parent's box.
const IN_BOX: &str = "inside its provider's box";
/// The parent runs in the Browser machine's box.
const IN_VM_BOX: &str = "inside the Browser machine's box";
/// The program that runs a capsule's machine. It builds its own sandbox, which
/// cannot be built from inside ours.
const MACHINE: &str = "capsule machine program with its own sandbox";
/// The program runs in a guest machine, not on this computer.
const GUEST: &str = "inside a guest machine";

/// file, function, starts, what it is.
const STARTS: &[(&str, &str, usize, &str)] = &[
    (
        "crates/elastos-provider-fence/src/stdio/linux.rs",
        "build",
        1,
        BOX,
    ),
    (
        "crates/elastos-provider-fence/src/stdio/linux.rs",
        "build_vm_host",
        1,
        BOX,
    ),
    (
        "crates/elastos-provider-fence/src/stdio/macos.rs",
        "build",
        1,
        BOX,
    ),
    (
        "crates/elastos-provider-fence/src/stdio/macos.rs",
        "build_vm_host",
        1,
        BOX,
    ),
    (
        "crates/elastos-runtime/src/provider/child_macos.rs",
        "macos_start",
        1,
        BOX,
    ),
    (
        "crates/elastos-runtime/src/provider/child_macos.rs",
        "watch",
        1,
        BOX,
    ),
    (
        "crates/elastos-runtime/src/provider/os_entry.rs",
        "macos_sandbox_command",
        1,
        BOX,
    ),
    (
        "crates/elastos-server/src/chat_cmd.rs",
        "return_to_home_if_requested",
        1,
        OWN,
    ),
    (
        "crates/elastos-server/src/custody_cmd.rs",
        "install_host_components",
        1,
        OWN,
    ),
    (
        "crates/elastos-server/src/home_cmd.rs",
        "run_action",
        1,
        OWN,
    ),
    (
        "crates/elastos-server/src/home_cmd.rs",
        "run_capsule_action",
        1,
        OWN,
    ),
    (
        "crates/elastos-server/src/runtime_control.rs",
        "managed_runtime_command",
        1,
        OWN,
    ),
    (
        "crates/elastos-server/src/first_update.rs",
        "start_keeper",
        1,
        OWN,
    ),
    (
        "crates/elastos-server/src/update_controller/beside.rs",
        "finish_cut_update",
        1,
        OWN,
    ),
    (
        "crates/elastos-server/src/update_controller.rs",
        "command",
        1,
        OWN,
    ),
    (
        "crates/elastos-server/src/update_controller.rs",
        "exec_controller",
        1,
        OWN,
    ),
    (
        "crates/elastos-server/src/update_controller.rs",
        "restart_home_host_after_archive_repair",
        1,
        OWN,
    ),
    (
        "crates/elastos-server/src/api/browser_front.rs",
        "start",
        1,
        FRONT,
    ),
    ("crates/elastos-server/src/household.rs", "program", 1, OWN),
    (
        "crates/elastos-server/src/key_keeper/home.rs",
        "begin",
        1,
        OWN,
    ),
    (
        "crates/elastos-server/src/photo_reader.rs",
        "start",
        1,
        SHUT,
    ),
    (
        "crates/elastos-server/src/connection_module_file.rs",
        "signed_by",
        1,
        SYSTEM,
    ),
    (
        "crates/elastos-server/src/computer_sleep.rs",
        "ask_macos",
        1,
        SYSTEM,
    ),
    (
        "crates/elastos-server/src/computer_sleep.rs",
        "caffeinate",
        1,
        SYSTEM,
    ),
    (
        "crates/elastos-server/src/computer_sleep.rs",
        "systemd_inhibit",
        1,
        SYSTEM,
    ),
    (
        "crates/elastos-server/src/computer_sleep.rs",
        "until_the_line_is_cut",
        1,
        SYSTEM,
    ),
    (
        "crates/elastos-server/src/c_apps.rs",
        "plain_command",
        1,
        DEVELOPER,
    ),
    (
        "crates/elastos-server/src/service_kit.rs",
        "build",
        1,
        DEVELOPER,
    ),
    (
        "crates/elastos-server/src/api/gateway_server.rs",
        "detect_advertisable_ips",
        1,
        SYSTEM,
    ),
    ("crates/elastos-tls/src/lib.rs", "detect_ips", 1, SYSTEM),
    (
        "crates/elastos-server/src/main.rs",
        "browser_openers",
        4,
        SYSTEM,
    ),
    (
        "crates/elastos-server/src/runtime_control.rs",
        "current_process_child_pids",
        1,
        SYSTEM,
    ),
    (
        "crates/elastos-server/src/runtime_control.rs",
        "process_env_contains_runtime_kind",
        1,
        SYSTEM,
    ),
    (
        "crates/elastos-server/src/setup/browser_linux.rs",
        "enable",
        1,
        SYSTEM,
    ),
    (
        "crates/elastos-server/src/setup/browser_linux.rs",
        "run_host_command",
        1,
        SYSTEM,
    ),
    (
        "crates/elastos-server/src/build_cmd/hermetic.rs",
        "inspect",
        1,
        DEVELOPER,
    ),
    (
        "crates/elastos-server/src/build_cmd/hermetic.rs",
        "run_hermetic_cargo",
        1,
        DEVELOPER,
    ),
    (
        "crates/elastos-server/src/build_cmd.rs",
        "cargo",
        1,
        DEVELOPER,
    ),
    (
        "crates/elastos-server/src/build_cmd.rs",
        "rustc_sysroot",
        1,
        DEVELOPER,
    ),
    (
        "crates/elastos-server/src/init.rs",
        "print_component_steps",
        2,
        DEVELOPER,
    ),
    (
        "crates/elastos-server/src/publish.rs",
        "run_publish_release",
        1,
        DEVELOPER,
    ),
    (
        "crates/elastos-server/src/publish.rs",
        "run_signed_publication",
        1,
        DEVELOPER,
    ),
    (
        "crates/elastos-server/src/publish.rs",
        "validate_publish_inputs",
        1,
        DEVELOPER,
    ),
    (
        "crates/elastos-crosvm/src/rootfs.rs",
        "get_or_create_data_disk",
        1,
        SYSTEM,
    ),
    ("crates/elastos-crosvm/src/vm.rs", "start", 1, MACHINE),
    ("crates/elastos-crosvm/src/vm.rs", "stop", 1, MACHINE),
    (
        "crates/elastos-vz/src/bin/browser-vz-engine-supervisor/linux.rs",
        "backend_command",
        1,
        IN_VM_BOX,
    ),
    (
        "crates/elastos-vz/src/bin/browser-vz-engine-supervisor/linux.rs",
        "command",
        1,
        IN_VM_BOX,
    ),
    (
        "crates/elastos-vz/src/bin/browser-vz-engine-supervisor/linux.rs",
        "create_rootfs_overlay",
        1,
        IN_VM_BOX,
    ),
    (
        "crates/elastos-vz/src/bin/browser-vz-engine-supervisor/linux.rs",
        "setup_check",
        1,
        IN_VM_BOX,
    ),
    (
        "crates/elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        "clone_or_copy_writable_rootfs",
        1,
        IN_VM_BOX,
    ),
    (
        "crates/elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        "overlay_guest_file",
        2,
        IN_VM_BOX,
    ),
    (
        "crates/elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        "overlay_guest_selkies_control_service",
        2,
        IN_VM_BOX,
    ),
    (
        "crates/elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        "shutdown_signal_sender_comm",
        1,
        IN_VM_BOX,
    ),
    (
        "crates/elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        "processes_with_config",
        1,
        IN_VM_BOX,
    ),
    (
        "crates/elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        "no_process_holds",
        1,
        IN_VM_BOX,
    ),
    (
        "crates/elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        "start_checked",
        1,
        IN_VM_BOX,
    ),
    (
        "crates/elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        "verify_virtualization_entitlement",
        2,
        IN_VM_BOX,
    ),
    (
        "capsules/browser-engine-adapter/src/supervisor.rs",
        "cleanup_selkies_session",
        3,
        IN_BOX,
    ),
    (
        "capsules/browser-engine-adapter/src/supervisor.rs",
        "run_supervisor_launch",
        1,
        IN_BOX,
    ),
    (
        "capsules/browser-engine-adapter/src/supervisor.rs",
        "run_supervisor_prewarm",
        1,
        IN_BOX,
    ),
    (
        "capsules/ipfs-provider/src/main.rs",
        "is_pid_alive",
        1,
        IN_BOX,
    ),
    (
        "capsules/ipfs-provider/src/main.rs",
        "ask_kubo_to_stop",
        1,
        IN_BOX,
    ),
    (
        "capsules/ipfs-provider/src/main.rs",
        "set_up_repo",
        1,
        IN_BOX,
    ),
    (
        "capsules/ipfs-provider/src/main.rs",
        "start_kubo",
        1,
        IN_BOX,
    ),
    (
        "capsules/ipfs-provider/src/public_store.rs",
        "init_public_repo",
        1,
        IN_BOX,
    ),
    (
        "capsules/ipfs-provider/src/public_store.rs",
        "public_start",
        1,
        IN_BOX,
    ),
    (
        "capsules/media-provider/src/lib.rs",
        "media_tool_runs",
        1,
        IN_BOX,
    ),
    (
        "capsules/media-provider/src/lib.rs",
        "run_ffmpeg_observed",
        1,
        IN_BOX,
    ),
    (
        "capsules/media-provider/src/lib.rs",
        "run_ffprobe_observed",
        1,
        IN_BOX,
    ),
    ("capsules/tunnel-provider/src/main.rs", "start", 1, IN_BOX),
    (
        "tools/browser-native-proxy-engine/src/main.rs",
        "run",
        1,
        DEVELOPER,
    ),
    (
        "tools/vsock-proxy/src/main.rs",
        "run_provider_mode",
        1,
        GUEST,
    ),
    (
        "tools/vsock-proxy/src/main.rs",
        "run_provider_tcp_mode",
        1,
        GUEST,
    ),
];

/// The helper starts outside the provider bridge and the plan each one uses.
const PLANNED: &[(&str, &str, &str)] = &[
    (
        "elastos-server/src/carrier_service.rs",
        "confined_command",
        "prepared.confined_command(",
    ),
    (
        "elastos-server/src/home_cmd.rs",
        "run_home_cli_renderer",
        "confined_home_cli_command(",
    ),
    (
        "elastos-server/src/home_cmd.rs",
        "confined_home_cli_command",
        ".confined_command(",
    ),
    (
        "elastos-server/src/protected_content_config.rs",
        "provision_command",
        ".confined_command(",
    ),
    (
        "elastos-server/src/protected_content_runtime/media_tool_start.rs",
        "run_version",
        "plan.command(path)",
    ),
    (
        "elastos-server/src/publish.rs",
        "start",
        ".confined_command(",
    ),
    (
        "elastos-server/src/setup.rs",
        "probe_arm64_model_engine",
        "plan.command(prepared.exec_path())",
    ),
    (
        "elastos-server/src/setup/browser_config.rs",
        "generate_with_migration",
        "plan.command(prepared.exec_path())",
    ),
    (
        "elastos-server/src/setup/browser_config.rs",
        "probe_native_host",
        "host_probe_command(",
    ),
    (
        "elastos-server/src/update.rs",
        "verify_installed_binary_version",
        ".confined_command(",
    ),
    (
        "elastos-server/src/server_infra.rs",
        "confined_browser_local_exit",
        "helper_plan::start(",
    ),
    (
        "elastos-runtime/src/provider/bridge.rs",
        "prepare_provider",
        "plan.command(executable)",
    ),
];

fn repo() -> PathBuf {
    fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."))
        .expect("the repository root exists")
}

/// The production text of every capsule and tool that is a Rust program.
fn program_sources(repo: &Path) -> BTreeMap<String, String> {
    let mut queue = vec![repo.join("elastos/crates/elastos-tls/src/lib.rs")];
    for root in ["capsules", "elastos/tools"] {
        for entry in fs::read_dir(repo.join(root)).expect("program folder") {
            let src = entry.expect("program entry").path().join("src");
            queue.extend(
                ["main.rs", "lib.rs"]
                    .map(|name| src.join(name))
                    .into_iter()
                    .filter(|path| path.is_file()),
            );
        }
    }
    let mut sources = BTreeMap::new();
    while let Some(path) = queue.pop() {
        let path = fs::canonicalize(&path).expect("a named source file exists");
        let name = path.strip_prefix(repo).expect("inside the repository");
        let name = name.to_string_lossy().replace('\\', "/");
        let name = name.strip_prefix("elastos/").unwrap_or(&name).to_string();
        if sources.contains_key(&name) {
            continue;
        }
        let raw = fs::read_to_string(&path)
            .expect("read a source file")
            .replace("\r\n", "\n");
        let text = without_test_items(&raw);
        queue.extend(children(&path, &text));
        sources.insert(name, text);
    }
    sources
}

fn all_sources() -> BTreeMap<String, String> {
    let mut sources = program_sources(&repo());
    sources.extend(
        production_sources()
            .into_iter()
            .map(|(name, text)| (format!("crates/{name}"), text)),
    );
    sources
}

/// Every place that differs from the lists above.
fn census_problems(sources: &BTreeMap<String, String>) -> Vec<String> {
    let mut found: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut problems = Vec::new();
    for (file, text) in sources {
        let code = code_only(text);
        for (at, _) in code.match_indices("Command::new(") {
            *found
                .entry((file.clone(), enclosing_fn(&code, at)))
                .or_default() += 1;
        }
        // A provider start without a plan, by call and by definition.
        for door in [
            ["ProviderBridge::", "spawn("].concat(),
            ["ProviderBridge::", "spawn_with_owned_helpers("].concat(),
            "fn spawn_with_owned_helpers(".to_string(),
        ] {
            for (at, _) in code.match_indices(&door) {
                problems.push(format!("{file}:{} uses {door}", enclosing_fn(&code, at)));
            }
        }
    }
    let listed: BTreeMap<(String, String), usize> = STARTS
        .iter()
        .map(|(file, function, count, _)| ((file.to_string(), function.to_string()), *count))
        .collect();
    assert_eq!(listed.len(), STARTS.len(), "a start is listed twice");
    for (place, count) in &found {
        if listed.get(place) != Some(count) {
            problems.push(format!(
                "{}:{} builds {count} process(es)",
                place.0, place.1
            ));
        }
    }
    for place in listed.keys().filter(|place| !found.contains_key(*place)) {
        problems.push(format!("{}:{} is listed and gone", place.0, place.1));
    }
    for (file, function, evidence) in PLANNED {
        let code = sources
            .get(&format!("crates/{file}"))
            .map(|text| code_only(text))
            .unwrap_or_default();
        if !code
            .match_indices(evidence)
            .any(|(at, _)| enclosing_fn(&code, at) == *function)
        {
            problems.push(format!("{file}:{function} does not use {evidence}"));
        }
    }
    problems
}

#[test]
fn every_native_program_starts_through_a_plan() {
    let problems = census_problems(&all_sources());
    assert!(problems.is_empty(), "start census: {problems:#?}");
}

/// Remove the plan from each start route of the six ordinary helpers in turn:
/// the census reports every one. `elastos share` uses the two in `main.rs`.
#[test]
fn the_census_covers_every_provider_start_route() {
    let clean = all_sources();
    let mut routes = 0;
    for (file, text) in &clean {
        for planned in [
            "ProviderBridge::spawn_ipfs(",
            "ProviderBridge::spawn_webspace(",
            "ProviderBridge::spawn_content_block_graph(",
            "ProviderBridge::spawn_exit(",
            "ProviderBridge::spawn_browser_engine(",
            "ProviderBridge::spawn_stdio(",
        ] {
            for (at, _) in code_only(text).match_indices(planned) {
                routes += 1;
                let mut planted = clean.clone();
                planted.get_mut(file).unwrap().replace_range(
                    at..at + planned.len(),
                    &["ProviderBridge::", "spawn("].concat(),
                );
                assert!(
                    !census_problems(&planted).is_empty(),
                    "{file} at {at}: the census missed this route"
                );
            }
        }
    }
    assert_eq!(routes, 13, "a start route of these helpers came or went");

    // The release import starts the storage helper without the bridge.
    let mut planted = clean.clone();
    let text = planted
        .get_mut("crates/elastos-server/src/publish.rs")
        .unwrap();
    *text = text.replace(
        "prepared.confined_command(plan)?",
        "tokio::process::Command::new(prepared.exec_path())",
    );
    assert!(
        !census_problems(&planted).is_empty(),
        "the census missed the release import"
    );
}

/// The check has to see a start wherever a builder may hide it.
#[test]
fn a_new_plain_start_is_found() {
    let code = code_only("fn helper() {\n    let c = tokio::process::Command::new(path);\n}\n");
    let at = code.find("Command::new(").unwrap();
    assert_eq!(enclosing_fn(&code, at), "helper");
}
