//! The question CORE-1 closes: does any production path install or start
//! something without the shared admission check?
//!
//! `every_executable_loader_has_an_authority_row` finds each install and start
//! call and fails on one without a row. This file reads those rows. A row whose
//! checks name the publisher (`CID+DID`, `CID+DID+closure`, or an approved
//! provider bundle) is bound to the shared check by `binds()`. Every other row
//! is listed here by name with the reason it is not, so a new unchecked path
//! needs a line in this file, and a path that gains the check must lose its line.

use super::*;

/// Why a row does not call the shared check itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Why {
    /// The caller admitted the bytes; this is the spawn or load it reaches.
    CallerAdmitted,
    /// A signed host program: its release row pins its digest and publisher at
    /// this start. It is one file, so it has no dependency to follow.
    SignedProgram,
    /// Fetched by content fingerprint; the folder is admitted before it is
    /// served or started.
    AdmittedAfterFetch,
    /// A media tool the owner hands to setup, asked for its version once before
    /// its fingerprint is recorded. A signed release's tool is checked before.
    OwnerSupplied,
    /// A program of the operating system, never a release item.
    OperatingSystem,
    /// A tool of the developer's own machine, in a developer command.
    DeveloperTool,
    /// A source Home without a release whose owner set `dev_mode = true`.
    SourceHomeOnly,
    /// The call was removed; its row stays at zero.
    Retired,
}

fn exceptions() -> Vec<(&'static str, &'static str, &'static str, Why)> {
    use Why::*;
    let bridge = "elastos-runtime/src/provider/bridge.rs";
    let fence_linux = "elastos-provider-fence/src/stdio/linux.rs";
    let fence_macos = "elastos-provider-fence/src/stdio/macos.rs";
    let watcher = "elastos-runtime/src/provider/child_macos.rs";
    let front = "elastos-server/src/api/browser_front.rs";
    let keeper = "elastos-server/src/key_keeper/home.rs";
    let reader = "elastos-server/src/photo_reader.rs";
    let os_entry = "elastos-runtime/src/provider/os_entry.rs";
    let carrier_service = "elastos-server/src/carrier_service.rs";
    let publish = "elastos-server/src/publish.rs";
    let control = "elastos-server/src/runtime_control.rs";
    let setup = "elastos-server/src/setup.rs";
    let browser = "elastos-server/src/setup/browser_config.rs";
    let browser_linux = "elastos-server/src/setup/browser_linux.rs";
    let update = "elastos-server/src/update.rs";
    let first_update = "elastos-server/src/first_update.rs";
    let controller = "elastos-server/src/update_controller.rs";
    let vz = "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs";
    let sleep = "elastos-server/src/computer_sleep.rs";
    let media_tool = "elastos-server/src/protected_content_runtime/media_tool_start.rs";
    vec![
        (media_tool, "run_version", "spawn()", OwnerSupplied),
        (
            "elastos-runtime/src/provider/failure_record.rs",
            "launch",
            "libc::fexecve",
            CallerAdmitted,
        ),
        (
            "elastos-runtime/src/provider/chain_resolver.rs",
            "restart_once",
            "ProviderBridge::spawn",
            CallerAdmitted,
        ),
        (
            bridge,
            "spawn_path_allow_with",
            "confined start",
            CallerAdmitted,
        ),
        (bridge, "spawn_confined_model_linux", "command", Retired),
        (bridge, "spawn_confined_model", "command", Retired),
        (
            bridge,
            "spawn_confined_model_with_engine_bundle",
            "command",
            Retired,
        ),
        (os_entry, "macos_sandbox_command", "command", CallerAdmitted),
        (os_entry, "macos_launch", "spawn()", CallerAdmitted),
        (front, "start", "command", CallerAdmitted),
        // The running program starts itself again as `elastos setup`.
        (
            "elastos-server/src/custody_cmd.rs",
            "install_host_components",
            "command",
            SignedProgram,
        ),
        // The running program again, by its second name. The updater checked it.
        (first_update, "start_keeper", "command", SignedProgram),
        (first_update, "start_keeper", "spawn()", SignedProgram),
        // The record of the update names the digest of the version it put back.
        (
            "elastos-server/src/update_controller/beside.rs",
            "finish_cut_update",
            "command",
            SignedProgram,
        ),
        (front, "start", "spawn()", CallerAdmitted),
        (keeper, "begin", "command", CallerAdmitted),
        (keeper, "begin", "spawn()", CallerAdmitted),
        (reader, "start", "command", CallerAdmitted),
        (reader, "start", "spawn()", CallerAdmitted),
        // The boxes: each starts the checked copy that the bridge prepared.
        (fence_linux, "build", "command", CallerAdmitted),
        (fence_linux, "build_vm_host", "command", CallerAdmitted),
        (fence_macos, "build", "command", OperatingSystem),
        (fence_macos, "build_vm_host", "command", OperatingSystem),
        (watcher, "macos_start", "command", CallerAdmitted),
        (watcher, "macos_start", "spawn()", CallerAdmitted),
        (watcher, "watch", "command", CallerAdmitted),
        (
            "elastos-server/src/setup/verified_executable.rs",
            "attach_std",
            "libc::fexecve",
            CallerAdmitted,
        ),
        (
            "elastos-server/src/runtime.rs",
            "watch_activation",
            "component.start_resident",
            CallerAdmitted,
        ),
        (
            "elastos-crosvm/src/provider.rs",
            "start",
            "vm.start",
            CallerAdmitted,
        ),
        (vz, "spawn_gated", "spawn()", CallerAdmitted),
        (vz, "run", "start_provider.start", CallerAdmitted),
        (
            "elastos-vz/src/provider.rs",
            "start",
            "vm.start",
            CallerAdmitted,
        ),
        (
            "elastos-server/src/api/gateway_server.rs",
            "detect_advertisable_ips",
            "command",
            OperatingSystem,
        ),
        (
            "elastos-server/src/connection_module_file.rs",
            "signed_by",
            "command",
            OperatingSystem,
        ),
        (sleep, "ask_macos", "command", OperatingSystem),
        (sleep, "caffeinate", "command", OperatingSystem),
        (sleep, "systemd_inhibit", "command", OperatingSystem),
        (sleep, "until_the_line_is_cut", "command", OperatingSystem),
        (sleep, "start", "spawn()", OperatingSystem),
        (
            "elastos-server/src/main.rs",
            "browser_openers",
            "command",
            OperatingSystem,
        ),
        (
            control,
            "current_process_child_pids",
            "command",
            OperatingSystem,
        ),
        (
            control,
            "process_env_contains_runtime_kind",
            "command",
            OperatingSystem,
        ),
        // Fixed /usr/bin/sudo and python3; the helper they read is the bytes
        // `read_admitted_helper` checked, passed on standard input.
        (browser_linux, "enable", "command", OperatingSystem),
        (
            browser_linux,
            "run_host_command",
            "command",
            OperatingSystem,
        ),
        (
            browser_linux,
            "run_host_command",
            "spawn()",
            OperatingSystem,
        ),
        (
            "elastos-server/src/service_kit.rs",
            "build",
            "command",
            DeveloperTool,
        ),
        (
            "elastos-server/src/build_cmd.rs",
            "cargo",
            "command",
            DeveloperTool,
        ),
        (
            "elastos-server/src/build_cmd.rs",
            "rustc_sysroot",
            "command",
            DeveloperTool,
        ),
        (
            "elastos-server/src/build_cmd/hermetic.rs",
            "inspect",
            "command",
            DeveloperTool,
        ),
        (
            "elastos-server/src/build_cmd/hermetic.rs",
            "run_hermetic_cargo",
            "command",
            DeveloperTool,
        ),
        (
            "elastos-server/src/c_apps.rs",
            "plain_command",
            "command",
            DeveloperTool,
        ),
        (
            "elastos-server/src/init.rs",
            "print_component_steps",
            "command",
            DeveloperTool,
        ),
        (publish, "run_publish_release", "command", DeveloperTool),
        (publish, "run_signed_publication", "command", DeveloperTool),
        (publish, "validate_publish_inputs", "command", DeveloperTool),
        (
            "elastos-server/src/run_cmd.rs",
            "resolve_capsule_dir",
            "content import",
            AdmittedAfterFetch,
        ),
        (
            "elastos-server/src/serve_cmd.rs",
            "run_serve",
            "content import",
            AdmittedAfterFetch,
        ),
        (
            "elastos-server/src/share_cmd.rs",
            "materialize_share_preview",
            "content import",
            AdmittedAfterFetch,
        ),
        (
            "elastos-server/src/runtime.rs",
            "load_dev_unsigned_component",
            "component.load_admitted",
            SourceHomeOnly,
        ),
        (
            "elastos-server/src/serve_cmd.rs",
            "shell_capsule_command",
            "command",
            Retired,
        ),
        (
            carrier_service,
            "send_raw_blocking",
            "spawn()",
            SignedProgram,
        ),
        (carrier_service, "spawn", "spawn()", SignedProgram),
        (
            "elastos-server/src/chat_cmd.rs",
            "return_to_home_if_requested",
            "command",
            SignedProgram,
        ),
        (
            "elastos-server/src/household.rs",
            "program",
            "command",
            SignedProgram,
        ),
        (
            "elastos-server/src/home_cmd.rs",
            "run_action",
            "command",
            SignedProgram,
        ),
        (
            "elastos-server/src/home_cmd.rs",
            "run_capsule_action",
            "command",
            SignedProgram,
        ),
        (publish, "start", "spawn()", SignedProgram),
        (control, "managed_runtime_command", "command", SignedProgram),
        (control, "ensure_managed_runtime", "spawn()", SignedProgram),
        (setup, "probe_arm64_model_engine", "spawn()", SignedProgram),
        (browser, "generate_with_migration", "spawn()", SignedProgram),
        (browser, "probe_native_host", "spawn()", SignedProgram),
        (
            update,
            "verify_installed_binary_version",
            "spawn()",
            SignedProgram,
        ),
        (controller, "command", "command", SignedProgram),
        (controller, "exec_controller", "command", SignedProgram),
        (
            controller,
            "restart_home_host_after_archive_repair",
            "command",
            SignedProgram,
        ),
        (
            "elastos-server/src/update_controller/child.rs",
            "spawn_inner",
            "spawn()",
            SignedProgram,
        ),
        (
            "elastos-crosvm/src/vm.rs",
            "start",
            "spawn()",
            SignedProgram,
        ),
        // The program that runs one app. The app was admitted before.
        (
            "elastos-server/src/worker_load_home.rs",
            "confined",
            "ProviderBridge::spawn",
            SignedProgram,
        ),
    ]
}

/// Checks that name both the content fingerprint and the publisher.
fn names_the_publisher(checks: &str) -> bool {
    matches!(checks, "CID+DID" | "CID+DID+closure")
        || checks == "signed bundle+closure+exact signed install grant+bound executable"
}

#[test]
fn every_row_passes_the_shared_check_or_is_a_named_exception() {
    let excused: BTreeMap<_, _> = exceptions()
        .into_iter()
        .map(|(file, function, call, why)| ((file, function, call.to_owned()), why))
        .collect();
    assert_eq!(excused.len(), exceptions().len(), "a repeated exception");
    // The VM host commands have their own table, which pins each to a signed
    // digest or a fixed system path. The userspace vsock program is the one
    // Runtime does not check at its own start: `admit_browser_host_programs`
    // checks it before the adapter starts, before each readiness question and
    // before each Engine launch.
    let vm_commands: BTreeSet<_> = source::vm_host_tools::COMMANDS
        .iter()
        .map(|command| (command.file, command.function, command.label.to_owned()))
        .collect();
    let mut unlisted = Vec::new();
    let mut used = BTreeSet::new();
    for row in rows().into_iter().chain(retired_shell_rows()) {
        let key = (row.file, row.function, row.call.clone());
        if vm_commands.contains(&key) {
            continue;
        }
        match excused.get(&key) {
            Some(why) => {
                assert!(
                    !names_the_publisher(row.checks),
                    "{key:?} passes the shared check; remove its exception"
                );
                assert_eq!(*why == Why::Retired, row.count == 0, "{key:?}");
                used.insert(key);
            }
            None if names_the_publisher(row.checks) => {}
            None => unlisted.push((key, row.checks)),
        }
    }
    assert!(
        unlisted.is_empty(),
        "these paths install or start something without the shared check: {unlisted:#?}"
    );
    let stale: Vec<_> = excused.keys().filter(|key| !used.contains(*key)).collect();
    assert!(stale.is_empty(), "exceptions without a row: {stale:#?}");
}

/// Each publisher-named row is bound to a call of the shared check, so the
/// words in its `checks` column cannot stand in for the call.
#[test]
fn every_row_that_names_the_publisher_is_bound_to_a_call() {
    let bound: BTreeSet<_> = binds()
        .into_iter()
        .map(|bind| (bind.file, bind.function))
        .collect();
    let through: BTreeMap<_, _> = [
        // These starts take the value an admitting function returns.
        (
            ("elastos-server/src/runtime.rs", "start_loaded"),
            "admit_bundle_closure or run_signer",
        ),
        (
            ("elastos-runtime/src/provider/bridge.rs", "spawn_command"),
            "CheckedExecutable",
        ),
        (
            (
                "elastos-server/src/setup.rs",
                "ensure_browser_vm_image_in_context_for_platform",
            ),
            "signed_image_for_home",
        ),
        (
            (
                "elastos-server/src/setup/browser_config.rs",
                "ensure_host_components",
            ),
            "admitted_row",
        ),
        (
            ("elastos-server/src/main.rs", "run_command"),
            "install_release",
        ),
    ]
    .into_iter()
    .collect();
    let loose: Vec<_> = rows()
        .into_iter()
        .filter(|row| names_the_publisher(row.checks))
        .map(|row| (row.file, row.function))
        .filter(|key| !bound.contains(key) && !through.contains_key(key))
        .collect();
    assert!(loose.is_empty(), "rows without a bound call: {loose:#?}");
}

/// What a shipped provider program may start itself. Runtime starts none of
/// these, so each names where its bytes were checked.
fn provider_program_starts() -> Vec<(&'static str, &'static str, usize, &'static str)> {
    let companion = "pinned by PROVIDER_HOST_TOOLS at the provider's start";
    let system = "operating-system tool; process query or stop";
    let browser = "admit_browser_host_programs before the adapter, each question and each launch";
    // The release signs the archive, not the two files in it. Setup writes
    // down what they hash to when it imports them from that archive.
    let imported = "pinned by imported_media_tool at the provider's start";
    vec![
        (
            "browser-engine-adapter/src/supervisor.rs",
            "run_supervisor_launch",
            1,
            browser,
        ),
        (
            "browser-engine-adapter/src/supervisor.rs",
            "run_supervisor_prewarm",
            1,
            browser,
        ),
        (
            "browser-engine-adapter/src/supervisor.rs",
            "cleanup_selkies_session",
            3,
            system,
        ),
        ("ipfs-provider/src/main.rs", "start_kubo", 1, companion),
        ("ipfs-provider/src/main.rs", "set_up_repo", 1, companion),
        ("ipfs-provider/src/main.rs", "is_pid_alive", 1, system),
        ("ipfs-provider/src/main.rs", "ask_kubo_to_stop", 1, system),
        (
            "ipfs-provider/src/public_store.rs",
            "public_start",
            1,
            companion,
        ),
        (
            "ipfs-provider/src/public_store.rs",
            "init_public_repo",
            1,
            companion,
        ),
        ("media-provider/src/lib.rs", "media_tool_runs", 1, imported),
        (
            "media-provider/src/lib.rs",
            "run_ffprobe_observed",
            1,
            imported,
        ),
        (
            "media-provider/src/lib.rs",
            "run_ffmpeg_observed",
            1,
            imported,
        ),
        ("tunnel-provider/src/main.rs", "start", 1, companion),
    ]
}

#[test]
fn provider_programs_start_only_listed_programs() {
    fn rust_files(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in fs::read_dir(dir).expect("capsule source folder") {
            let path = entry.expect("capsule source entry").path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                if !matches!(name.as_str(), "target" | "tests" | "node_modules") {
                    rust_files(&path, found);
                }
            } else if name.ends_with(".rs")
                && !matches!(name.as_str(), "tests.rs" | "test_support.rs")
            {
                found.push(path);
            }
        }
    }
    let capsules = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules");
    let mut files = Vec::new();
    rust_files(&capsules, &mut files);
    let needle = ["Command", "::new("].concat();
    let mut found = BTreeMap::<(String, String), usize>::new();
    for file in files
        .iter()
        .filter(|file| file.components().any(|part| part.as_os_str() == "src"))
    {
        let raw = fs::read_to_string(file).unwrap().replace("\r\n", "\n");
        let code = source::code_only(&source::without_test_items(&raw));
        let name = file
            .strip_prefix(&capsules)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        for (at, _) in code.match_indices(&needle) {
            *found
                .entry((name.clone(), source::enclosing_fn(&code, at)))
                .or_default() += 1;
        }
    }
    let listed: BTreeMap<_, _> = provider_program_starts()
        .into_iter()
        .map(|(file, function, count, _)| ((file.to_owned(), function.to_owned()), count))
        .collect();
    assert_eq!(
        found, listed,
        "a provider program starts something this list does not name"
    );
    // No start is left unchecked: every reason names one of the known gates.
    let gates = [
        "pinned by PROVIDER_HOST_TOOLS",
        "pinned by imported_media_tool",
        "admit_browser_host_programs",
        "operating-system tool",
    ];
    let open: Vec<_> = provider_program_starts()
        .into_iter()
        .filter(|(.., checked)| !gates.iter().any(|gate| checked.starts_with(gate)))
        .collect();
    assert!(open.is_empty(), "starts with no check: {open:?}");
}

/// The gates that check what a provider program starts stay on their paths.
#[test]
fn provider_started_programs_keep_their_gates() {
    let sources = source::production_sources();
    for (file, function, needle) in [
        (
            "elastos-server/src/binaries.rs",
            "bind_provider_home",
            "with_host_tools(",
        ),
        (
            "elastos-server/src/binaries.rs",
            "with_host_tools",
            "checked_host_tool(",
        ),
        (
            "elastos-server/src/binaries.rs",
            "with_host_tools",
            "imported_media_tool(",
        ),
        (
            "elastos-server/src/setup.rs",
            "checked_host_tool",
            "admit_installed_native_component(",
        ),
        (
            "elastos-server/src/setup.rs",
            "checked_host_tool",
            "member_sha256(",
        ),
        (
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            "admit_browser_host_programs(",
        ),
        (
            "elastos-server/src/setup.rs",
            "admit_browser_host_use",
            "admit_browser_host_programs(",
        ),
        (
            "elastos-server/src/api/gateway_browser_engine.rs",
            "resolve_browser_engine_adapter",
            "admit_browser_host_use(",
        ),
        // Another Home that uses this one's Engine asks it here.
        (
            "elastos-server/src/carrier_engine.rs",
            "invoke",
            "admit_browser_host_use(",
        ),
        (
            "elastos-server/src/api/gateway_browser_remote.rs",
            "invoke",
            "admit_browser_host_use(",
        ),
        (
            "elastos-server/src/api/gateway_browser_remote.rs",
            "launch",
            "admit_browser_host_use(",
        ),
        (
            "elastos-server/src/api/gateway_browser.rs",
            "execute_browser_open",
            "admit_browser_host_use(",
        ),
        (
            "elastos-runtime/src/provider/checked_executable.rs",
            "verify_at_spawn",
            "program.open_verified(",
        ),
    ] {
        let code = source::code_only(&sources[file]);
        assert!(
            code.match_indices(needle)
                .any(|(at, _)| source::enclosing_fn(&code, at) == function),
            "{file}::{function} lost {needle}"
        );
    }
}
