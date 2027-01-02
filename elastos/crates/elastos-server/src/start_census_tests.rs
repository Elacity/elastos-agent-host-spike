//! Census of capsule starts.
//!
//! One test finds every production call of a capsule load, a capsule spawn or
//! `register_capsule` in `elastos-server`, `elastos-runtime` and the VM host
//! crates (including the VZ supervisor), and fails
//! unless each call sits in a place this file lists with the gate named in one
//! short phrase.
//!
//! Test code is left out by construction. The sources are the closure of
//! `mod` and `include!` from the listed library and binary roots after
//! every `#[cfg(test)]` item is removed. So an inline test module, a
//! `mod tests;` declaration and a file included only from a test module are
//! never read. This module is not reachable from those roots, and every needle
//! below is built from parts at run time, so this file never counts itself.
//!
//! A capsule load or spawn is one of:
//!
//! - `.load`, `.start`, `.start_resident`, `.load_admitted` or
//!   `.load_admitted_sealed` on a
//!   compute-provider receiver: `component`, `compute`, `vm`, `crosvm`, `vz`,
//!   or any name that ends in `provider`;
//! - `.launch_capsule`, the supervisor's VM launch;
//! - native provider bridge spawns and every zero-argument call to `spawn`,
//!   including command builders for host process starts;
//! - `.register_capsule`.
//!
//! Each row names the gate that applies at that start and, for a native
//! program, its box. `boxed_starts` goes further: it checks that each of them
//! starts through a confinement plan. The P2-2 phrase marks starts that still
//! await that authority check.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

mod boxed_starts;
pub(super) mod vm_host_tools;

/// A listed caller: the file, the function that makes the call, the call as a
/// label, how many times that function makes it, and the gate in one phrase.
struct Place {
    file: String,
    function: String,
    label: String,
    calls: usize,
    gate: String,
}

/// One call found in the sources.
pub(super) struct Site {
    pub(super) file: String,
    pub(super) function: String,
    pub(super) label: String,
}

/// The needle fragments. They are joined only at run time.
const LOAD: &[&str] = &["lo", "ad"];
const START: &[&str] = &["sta", "rt"];
const START_RESIDENT: &[&str] = &["start_", "resident"];
const LOAD_ADMITTED: &[&str] = &["load_", "admitted"];
const LOAD_SEALED: &[&str] = &["load_admitted_", "sealed"];
const REGISTER: &[&str] = &["register_", "capsule"];
const LAUNCH: &[&str] = &["launch_", "capsule"];
const SPAWN: &[&str] = &["Provider", "Bridge::spawn"];
const COMMAND_SPAWN: &[&str] = &[".", "spa", "wn()"];
const CONFINED_EXEC: &[&str] = &["libc::f", "execve("];
const PATH_EXEC: &[&str] = &["libc::", "execve("];

fn joined(parts: &[&str]) -> String {
    parts.concat()
}

fn label_of(receiver: &str, method: &str) -> String {
    [receiver, ".", method].concat()
}

fn place(file: &str, function: &str, label: String, calls: usize, gate: &str) -> Place {
    Place {
        file: file.to_string(),
        function: function.to_string(),
        label,
        calls,
        gate: gate.to_string(),
    }
}

/// Every production caller of a capsule load, spawn or registration, with the
/// gate that holds it. A row is stale the moment its call moves or the
/// function it names goes away.
fn places() -> Vec<Place> {
    let stdio_spawn = [joined(SPAWN).as_str(), "_stdio"].concat();
    let webspace_spawn = [joined(SPAWN).as_str(), "_webspace"].concat();
    let exit_spawn = [joined(SPAWN).as_str(), "_exit"].concat();
    let ipfs_spawn = [joined(SPAWN).as_str(), "_ipfs"].concat();
    let browser_spawn = [joined(SPAWN).as_str(), "_browser_engine"].concat();
    let graph_spawn = [joined(SPAWN).as_str(), "_content_block_graph"].concat();
    let media_spawn = [joined(SPAWN).as_str(), "_media"].concat();
    let availability_spawn = [joined(SPAWN).as_str(), "_availability"].concat();
    let custody_spawn = [joined(SPAWN).as_str(), "_custody"].concat();
    let protect_spawn = [joined(SPAWN).as_str(), "_protect"].concat();
    let tunnel_spawn = [joined(SPAWN).as_str(), "_tunnel"].concat();
    let site_spawn = [joined(SPAWN).as_str(), "_site"].concat();
    let load = joined(LOAD);
    let start = joined(START);
    let resident = joined(START_RESIDENT);
    let admitted = joined(LOAD_ADMITTED);
    let sealed = joined(LOAD_SEALED);
    let register = joined(REGISTER);
    let launch = joined(LAUNCH);
    let spawn = joined(SPAWN);
    let mut listed = vec![
        place(
            "elastos-server/src/worker_load_home.rs",
            "confined",
            spawn.clone(),
            1,
            "installed worker, checked executable, zero rights",
        ),
        place(
            "elastos-server/src/runtime.rs",
            "load_dev_unsigned_component",
            label_of("component", &admitted),
            1,
            "dev mode only: owner set dev_mode = true; nothing checked",
        ),
        place(
            "elastos-server/src/runtime.rs",
            "run_signer",
            label_of("component", &admitted),
            1,
            "folder start: admitted walk CID, signer; requires refused",
        ),
        place(
            "elastos-server/src/runtime.rs",
            "run_signer",
            label_of("provider", &load),
            1,
            "folder CID, publisher and closure; source Home exception",
        ),
        place(
            "elastos-server/src/runtime.rs",
            "start_by_bundle",
            label_of("component", &admitted),
            1,
            "start by CID: verified bundle CID; signature checked separately",
        ),
        place(
            "elastos-server/src/runtime.rs",
            "start_by_bundle",
            label_of("component", &sealed),
            1,
            "start by CID: verified bundle CID; signature checked separately",
        ),
        place(
            "elastos-server/src/runtime.rs",
            "start_resident_by_bundle_observed",
            label_of("component", &admitted),
            1,
            "resident start by CID: verified v2 bundle CID and closure",
        ),
        place(
            "elastos-server/src/runtime.rs",
            "start_loaded",
            label_of("provider", &start),
            1,
            "runs the capsule its start loaded",
        ),
        place(
            "elastos-server/src/runtime.rs",
            "start_loaded",
            register.clone(),
            1,
            "records the capsule its start loaded",
        ),
        place(
            "elastos-server/src/runtime.rs",
            "watch_activation",
            label_of("component", &resident),
            1,
            "resident start: admitted component handle and held activation",
        ),
        place(
            "elastos-server/src/carrier_service.rs",
            "spawn",
            "spawn()".to_string(),
            1,
            "tunnel service only: signed capsule, tunnel box",
        ),
        place(
            "elastos-server/src/carrier_service.rs",
            "send_raw_blocking",
            "spawn()".to_string(),
            1,
            "signed release closure and installed executable digest",
        ),
        place(
            "elastos-runtime/src/provider/bridge.rs",
            "spawn_command",
            "spawn()".to_string(),
            1,
            "checked executable and required OS confinement plan",
        ),
        place(
            "elastos-runtime/src/provider/os_entry.rs",
            "macos_launch",
            "spawn()".to_string(),
            1,
            "admitted grant, checked storage, Seatbelt profile",
        ),
        place(
            "elastos-runtime/src/provider/failure_record.rs",
            "launch",
            "libc::fexecve".to_string(),
            1,
            "B3 S10: admitted rights, checked root identity, bound executable",
        ),
        place(
            "elastos-server/src/api/browser_front.rs",
            "start",
            "spawn()".to_string(),
            1,
            "the running elastos program itself as browser front; no capsule bytes",
        ),
        place(
            "elastos-server/src/key_keeper/home.rs",
            "begin",
            "spawn()".to_string(),
            1,
            "the running elastos program itself as key keeper; no capsule bytes",
        ),
        place(
            "elastos-server/src/photo_reader.rs",
            "start",
            "spawn()".to_string(),
            1,
            "the running elastos program itself as photo reader; no capsule bytes",
        ),
        place(
            "elastos-server/src/protected_content_runtime/media_tool_start.rs",
            "run_version",
            "spawn()".to_string(),
            1,
            "setup's one version question to an owner-supplied media tool",
        ),
        // The macOS watcher re-execs the running elastos binary itself; the
        // child runs only CheckedExecutable bytes under the admitted Seatbelt plan.
        place(
            "elastos-runtime/src/provider/child_macos.rs",
            "macos_start",
            "spawn()".to_string(),
            1,
            "self-pinned elastos watcher re-exec; no capsule bytes",
        ),
        place(
            "elastos-runtime/src/provider/chain_resolver.rs",
            "restart_once",
            spawn.clone(),
            1,
            "chain path allow-list; same checked binary and inputs",
        ),
        place(
            "elastos-server/src/setup/verified_executable.rs",
            "attach_std",
            "libc::fexecve".to_string(),
            1,
            "held descriptor; signed release or explicit source Home dev image",
        ),
        // Both serve paths retired the shell process. Keep the signed starts at zero.
        place(
            "elastos-server/src/main.rs",
            "serve_web_capsule",
            "spawn()".to_string(),
            0,
            "CID+DID for the signed host-only shell executable",
        ),
        place(
            "elastos-server/src/serve_cmd.rs",
            "run_serve",
            "spawn()".to_string(),
            0,
            "CID+DID for the signed host-only shell executable",
        ),
        place(
            "elastos-server/src/setup/browser_linux.rs",
            "run_host_command",
            "spawn()".to_string(),
            1,
            "Browser setup helper; outside capsule start",
        ),
        place(
            "elastos-server/src/first_update.rs",
            "start_keeper",
            "spawn()".to_string(),
            1,
            "the running program by its second name; the updater checked it",
        ),
        place(
            "elastos-server/src/update_controller/child.rs",
            "spawn_inner",
            "spawn()".to_string(),
            1,
            "held signed executable and owned update child process",
        ),
        place(
            "elastos-server/src/computer_sleep.rs",
            "start",
            "spawn()".to_string(),
            1,
            "the system's own sleep tools, by fixed places; outside capsule start",
        ),
        place(
            "elastos-server/src/protected_content_config.rs",
            "provision_custody_node_with_installed_provider",
            "spawn()".to_string(),
            1,
            "CID+DID for the signed custody program; its state folder only",
        ),
        place(
            "elastos-server/src/publish.rs",
            "start",
            "spawn()".to_string(),
            1,
            "publication import: private store and one snapshot folder",
        ),
        place(
            "elastos-server/src/runtime_control.rs",
            "ensure_managed_runtime",
            "spawn()".to_string(),
            1,
            "signed release binary held at start; source Home dev_mode = true",
        ),
        place(
            "elastos-server/src/setup.rs",
            "probe_arm64_model_engine",
            "spawn()".to_string(),
            1,
            "setup compatibility probe: engine folder read, no network",
        ),
        place(
            "elastos-server/src/setup/browser_config.rs",
            "generate_with_migration",
            "spawn()".to_string(),
            1,
            "Browser config generator: setup folders read, staging write",
        ),
        place(
            "elastos-server/src/setup/browser_config.rs",
            "probe_native_host",
            "spawn()".to_string(),
            1,
            "Browser host probe: devices or signature tool, no Home folder",
        ),
        place(
            "elastos-server/src/update.rs",
            "verify_installed_binary_version",
            "spawn()".to_string(),
            1,
            "update version probe: no Home folder, no network",
        ),
        // The load moved into load_serve_microvm (upstream 2.0.2's name), which
        // checks the entrypoint first.
        place(
            "elastos-server/src/serve_cmd.rs",
            "load_serve_microvm",
            label_of("provider", &load),
            1,
            "entrypoint, folder CID, publisher and closure before MicroVM load",
        ),
        place(
            "elastos-server/src/serve_cmd.rs",
            "run_serve",
            label_of("vm_provider", &start),
            1,
            "start follows admitted MicroVM load",
        ),
        place(
            "elastos-server/src/serve_cmd.rs",
            "run_serve",
            register.clone(),
            1,
            "records the admitted MicroVM its start loaded",
        ),
        place(
            "elastos-server/src/supervisor.rs",
            "handle_request",
            launch.clone(),
            1,
            "signed release capsule closure",
        ),
        place(
            "elastos-server/src/supervisor.rs",
            "launch_capsule",
            label_of("vm", &start),
            1,
            "signed release capsule closure",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            spawn.clone(),
            // The model start uses spawn_confined_model. The scanner still
            // labels that prefix as the plain spawn.
            1,
            "CID+DID+closure; model: one confined start on macOS and Linux",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            graph_spawn,
            1,
            "CID+DID+closure; block graph: coord file read, loopback HTTP",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            exit_spawn,
            1,
            "CID+DID+closure; Exit: named unix sockets, TCP, UDP and DNS out",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            browser_spawn,
            1,
            "CID+DID+closure; Browser engine: helper tree, VM roots and IPC sockets",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            webspace_spawn.clone(),
            1,
            "CID+DID+closure; WebSpace: prepare guard, own state folder, pipes",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "setup_server_infrastructure_impl",
            stdio_spawn.clone(),
            1,
            "CID+DID+closure; net provider: stdio-only OS confinement plan",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "register_installed_home_media",
            media_spawn,
            1,
            "CID+DID+closure; media: staging root, ffprobe, ffmpeg, no network",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "spawn_allow_listed_provider",
            spawn.clone(),
            1,
            "CID+DID+closure; localhost, object, chain path allow-list",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "spawn_allow_listed_provider",
            [spawn.as_str(), "_stdio"].concat(),
            1,
            "Windows arm: the bridge refuses before a process",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "spawn_did_provider",
            [spawn.as_str(), "_confined"].concat(),
            1,
            "CID+DID+closure and confined storage",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "register_ipfs_provider_plane_with_role",
            ipfs_spawn.clone(),
            1,
            "CID+DID+closure; IPFS: repos, kubo exec, loopback, swarm TCP/UDP",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "register_availability_provider_plane",
            availability_spawn,
            1,
            "CID+DID; availability: outbound HTTP/HTTPS and DNS, no Home writes",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "register_chain_provider_plane",
            spawn.clone(),
            1,
            "CID+DID+closure via AdmittedProvider::admit_path; chain: path allow-list",
        ),
        place(
            "elastos-server/src/provider_install.rs",
            "start_approved_provider_bundle_within",
            [spawn.as_str(), "_confined"].concat(),
            1,
            "P2-10: signed bundle+closure, signed approval, confined executable",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "spawn_wallet_provider",
            [spawn.as_str(), "_confined"].concat(),
            1,
            "CID+DID+closure and confined storage",
        ),
        // Upstream 2.0.2 moved these starts to protected_content_runtime/custody.rs.
        place(
            "elastos-server/src/protected_content_runtime/custody.rs",
            "spawn_custody_provider",
            custody_spawn,
            1,
            "CID+DID; custody: named pool roots, no network",
        ),
        place(
            "elastos-server/src/protected_content_runtime/custody.rs",
            "register_protect_provider",
            protect_spawn,
            1,
            "CID+DID; protect: protocol pipes, no path and no network",
        ),
        place(
            "elastos-server/src/protected_content_runtime/custody.rs",
            "register_protected_content_decrypt_provider",
            stdio_spawn,
            1,
            "CID+DID; decrypt provider: stdio-only OS confinement plan",
        ),
        place(
            "elastos-server/src/public_ipfs_store.rs",
            "launch_public_provider",
            ipfs_spawn.clone(),
            1,
            "CID+DID+closure; IPFS: repos, kubo exec, loopback and swarm TCP/UDP",
        ),
        place(
            "elastos-server/src/main.rs",
            "get_operator_ipfs_bridge",
            ipfs_spawn.clone(),
            1,
            "CID+DID+closure; IPFS: repos, kubo exec, loopback and swarm TCP/UDP",
        ),
        place(
            "elastos-server/src/main.rs",
            "get_content_registry_with_local_ipfs_backend",
            ipfs_spawn.clone(),
            1,
            "CID+DID+closure; IPFS: repos, kubo exec, loopback and swarm TCP/UDP",
        ),
        place(
            "elastos-server/src/main.rs",
            "get_tunnel_bridge",
            tunnel_spawn.clone(),
            1,
            "CID+DID; tunnel: cloudflared exec, outbound TCP/UDP/QUIC and DNS",
        ),
        place(
            "elastos-server/src/gateway_cmd.rs",
            "register_installed_ipfs_provider",
            ipfs_spawn,
            1,
            "CID+DID+closure; IPFS: repos, kubo exec, loopback and swarm TCP/UDP",
        ),
        place(
            "elastos-server/src/site_cmd.rs",
            "get_site_bridge",
            site_spawn,
            1,
            "CID+DID; site: read-only site root and loopback TCP bind",
        ),
        place(
            "elastos-server/src/site_cmd.rs",
            "get_tunnel_bridge",
            tunnel_spawn,
            1,
            "CID+DID; tunnel: cloudflared exec, outbound TCP/UDP/QUIC and DNS",
        ),
        place(
            "elastos-server/src/webspace_cmd.rs",
            "spawn_webspace_bridge",
            webspace_spawn,
            1,
            "CID+DID+closure; WebSpace: private state directory and protocol pipes",
        ),
    ];
    for command in vm_host_tools::COMMANDS {
        listed.push(place(
            command.file,
            command.function,
            command.label.into(),
            1,
            if command.function == "backend_command" {
                "signed vhost-device-vsock payload inside fixed /usr/bin/bwrap"
            } else if command.os_path.is_empty() {
                "publisher-signed release executable checksum at spawn"
            } else {
                "fixed OS-tool: absolute path, no search"
            },
        ));
    }
    listed.push(place(
        "elastos-crosvm/src/provider.rs",
        "start",
        "vm.start".into(),
        1,
        "capsule machine start; the machine is the capsule's isolation",
    ));
    listed.push(place(
        "elastos-crosvm/src/vm.rs",
        "start",
        "spawn()".into(),
        1,
        "publisher-signed release executable checksum at spawn",
    ));
    listed.push(place(
        "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        "spawn_gated",
        "spawn()".into(),
        1,
        "checked helpers or fixed OS tools; fork serialization",
    ));
    listed.push(place(
        "elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs",
        "run",
        "start_provider.start".into(),
        1,
        "capsule machine start; the machine is the capsule's isolation",
    ));
    listed.push(place(
        "elastos-vz/src/provider.rs",
        "start",
        "vm.start".into(),
        1,
        "capsule machine start; the machine is the capsule's isolation",
    ));
    listed
}

#[test]
fn backend_command_names_its_signed_payload_gate() {
    let rows = places();
    let row = rows
        .iter()
        .find(|row| row.function == "backend_command")
        .unwrap();
    assert_eq!(
        row.gate,
        "signed vhost-device-vsock payload inside fixed /usr/bin/bwrap"
    );
}

/// One row: every found call is listed, and every listed place still has its
/// calls. A new caller, a removed row and a renamed function each fail it.
#[test]
fn every_capsule_load_spawn_and_registration_is_listed_with_its_gate() {
    let sources = production_sources();
    assert!(
        !sources
            .keys()
            .any(|file| file.ends_with("start_census_tests.rs")),
        "this file must not be in the production set"
    );

    let mut found: BTreeMap<(String, String, String), usize> = BTreeMap::new();
    for (file, text) in &sources {
        for site in sites(file, text) {
            *found
                .entry((site.file, site.label, site.function))
                .or_default() += 1;
        }
    }

    let listed = places();
    let mut keys = BTreeSet::new();
    for place in &listed {
        assert!(!place.gate.trim().is_empty(), "{}: no gate", place.file);
        assert!(
            place.gate.len() <= 72,
            "{}: the gate is one short phrase",
            place.file
        );
        let key = (
            place.file.clone(),
            place.label.clone(),
            place.function.clone(),
        );
        assert!(keys.insert(key.clone()), "{key:?} is listed twice");
        let calls = found.get(&key).copied().unwrap_or(0);
        assert_eq!(
            calls, place.calls,
            "stale or moved row for {key:?}: {} of {} calls found",
            calls, place.calls
        );
    }

    let mut unlisted: Vec<(&(String, String, String), &usize)> = found
        .iter()
        .filter(|(key, _)| !keys.contains(*key))
        .collect();
    unlisted.sort();
    assert!(unlisted.is_empty(), "unlisted callers: {unlisted:#?}");
}

/// Each place that brings an app's bytes to a compiler or starts the program
/// that has one: how often, and the gate before it.
const COMPILES: &[(&str, &str, &str, usize, &str)] = &[
    (
        "elastos-compute/src/providers/component.rs",
        "in_workers",
        "launcher",
        1,
        "keeps the launcher that load_checked asks",
    ),
    (
        "elastos-server/src/setup/verified_executable.rs",
        "prepare_in_place",
        "prepare",
        1,
        "no app: the verified bytes of an installed program",
    ),
    (
        "elastos-server/src/setup.rs",
        "prepare_installed_component",
        "prepare",
        1,
        "no app: the verified bytes of an installed program",
    ),
    (
        "elastos-server/src/protected_content_runtime/publish_engine.rs",
        "publish_runtime_custody_protected_artifact",
        "prepare",
        1,
        "no app: the pool that will keep a fresh copy",
    ),
    (
        "elastos-server/src/protected_content_pool_open.rs",
        "prepare",
        "prepare",
        1,
        "no app: a request to the custody server",
    ),
    (
        "elastos-server/src/custody_cmd.rs",
        "install_host_components",
        "prepare",
        1,
        "no app: Home's own checked program",
    ),
    (
        "elastos-server/src/api/gateway_public_web_viewer_backend.rs",
        "prepare_custody_viewer",
        "prepare",
        1,
        "no app: a request to the custody server",
    ),
    (
        "elastos-server/src/gateway_cmd.rs",
        "run_gateway_direct_with_ready",
        "prepare",
        1,
        "no app: the archives of the release, for a restart",
    ),
    (
        "elastos-server/src/setup/verified_executable.rs",
        "prepare_with_any_room",
        "prepare",
        1,
        "no app: Home's own checked program",
    ),
    (
        "elastos-server/src/setup/verified_executable_windows.rs",
        "prepare_with_any_room",
        "prepare",
        1,
        "no app: Home's own checked program",
    ),
    (
        "elastos-server/src/binaries.rs",
        "prepare",
        "prepare",
        1,
        "no app: the checked bytes of an installed program",
    ),
    (
        "elastos-runtime/src/provider/bridge.rs",
        "spawn_path_allow_with",
        "prepare",
        1,
        "no app: the helper that names chain addresses",
    ),
    (
        "elastos-runtime/src/provider/bridge.rs",
        "spawn_command",
        "prepare",
        1,
        "no app: the command line of a provider's box",
    ),
    (
        "elastos-server/src/protected_content_config.rs",
        "provision_custody_node_with_installed_provider",
        "prepare",
        1,
        "no app: the custody program's own state folder",
    ),
    (
        "elastos-component-worker/src/main.rs",
        "",
        "run_v1",
        1,
        "the import",
    ),
    (
        "elastos-component-worker/src/load.rs",
        "answer",
        "SpaceProgram",
        2,
        "inside the confined worker, on the bytes Home sent",
    ),
    (
        "elastos-abilities/src/lib.rs",
        "change",
        "prepare",
        1,
        "no app: the next list of parts, beside the one that counts",
    ),
    (
        "elastos-abilities/src/program.rs",
        "new",
        "from_binary",
        1,
        "inside the confined worker, on the bytes Home sent: only it has this module",
    ),
    (
        "elastos-compute/src/providers/space_program.rs",
        "",
        "SpaceProgram",
        2,
        "the type itself, which only the worker program makes",
    ),
    (
        "elastos-compute/src/providers/mod.rs",
        "",
        "SpaceProgram",
        1,
        "the name the worker program uses",
    ),
    (
        "elastos-component-worker/src/resident.rs",
        "",
        "AppCode",
        1,
        "the import",
    ),
    (
        "elastos-component-worker/src/resident.rs",
        "",
        "run_v1_app",
        1,
        "the import",
    ),
    (
        "elastos-component-worker/src/resident.rs",
        "",
        "run_v2_app",
        1,
        "the import",
    ),
    (
        "elastos-component-worker/src/resident.rs",
        "",
        "run_v2_guest",
        1,
        "the import",
    ),
    (
        "elastos-component-worker/src/resident.rs",
        "run",
        "AppCode",
        2,
        "inside the confined worker, on the bytes Home sent",
    ),
    (
        "elastos-component-worker/src/resident.rs",
        "run",
        "run_v1",
        1,
        "inside the confined worker, on the bytes Home sent",
    ),
    (
        "elastos-component-worker/src/resident.rs",
        "run",
        "run_v1_app",
        1,
        "inside the confined worker, on the bytes Home sent",
    ),
    (
        "elastos-component-worker/src/resident.rs",
        "run",
        "run_v2_app",
        1,
        "inside the confined worker, on the bytes Home sent",
    ),
    (
        "elastos-component-worker/src/resident.rs",
        "run",
        "run_v2_guest",
        1,
        "inside the confined worker, on the bytes Home sent",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "run_v1",
        "AppCode",
        1,
        "inside the confined worker, on the bytes Home sent",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "run_v1_app",
        "AppCode",
        1,
        "inside the confined worker, on the bytes Home sent",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "run_v1_epoch_test",
        "AppCode",
        1,
        "inside the confined worker, on the bytes Home sent",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "run_v2",
        "AppCode",
        3,
        "inside the confined worker, on the bytes Home sent",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "run_v2_app",
        "AppCode",
        1,
        "inside the confined worker, on the bytes Home sent",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "run_v2_guest",
        "AppCode",
        1,
        "inside the confined worker, on the bytes Home sent",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "run_with_state",
        "AppCode",
        1,
        "inside the confined worker, on the bytes Home sent",
    ),
    (
        "elastos-compute/src/providers/mod.rs",
        "",
        "AppCode",
        1,
        "the name the worker program uses",
    ),
    (
        "elastos-compute/src/providers/mod.rs",
        "",
        "run_v1",
        1,
        "the name the worker program uses",
    ),
    (
        "elastos-compute/src/providers/mod.rs",
        "",
        "run_v1_app",
        1,
        "the name the worker program uses",
    ),
    (
        "elastos-compute/src/providers/mod.rs",
        "",
        "run_v2_app",
        1,
        "the name the worker program uses",
    ),
    (
        "elastos-compute/src/providers/mod.rs",
        "",
        "run_v2_guest",
        1,
        "the name the worker program uses",
    ),
    (
        "elastos-server/src/chat_cmd.rs",
        "return_to_home_if_requested",
        "prepare",
        1,
        "no app: Home's own checked program",
    ),
    (
        "elastos-server/src/home_cmd.rs",
        "run_action",
        "prepare",
        1,
        "no app: Home's own checked program",
    ),
    (
        "elastos-server/src/home_cmd.rs",
        "run_capsule_action",
        "prepare",
        1,
        "no app: Home's own checked program",
    ),
    (
        "elastos-server/src/runtime_control.rs",
        "ensure_managed_runtime",
        "prepare",
        1,
        "no app: Home's own checked program",
    ),
    (
        "elastos-server/src/custody_consent.rs",
        "sign",
        "prepare",
        1,
        "no app: a notice to sign",
    ),
    (
        "elastos-server/src/custody_owner_requests.rs",
        "sign",
        "prepare",
        1,
        "no app: a notice to sign",
    ),
    (
        "elastos-server/src/custody_pool_notices.rs",
        "sign",
        "prepare",
        1,
        "no app: a notice to sign",
    ),
    (
        "elastos-server/src/custody_pool_notices.rs",
        "sign_descriptor",
        "prepare",
        1,
        "no app: a notice to sign",
    ),
    (
        "elastos-server/src/protected_content_pool_open.rs",
        "prepare_servers",
        "prepare",
        1,
        "no app: a request to the custody server",
    ),
    (
        "elastos-server/src/update.rs",
        "prepare_release",
        "prepare",
        1,
        "no app: the files of an update",
    ),
    (
        "elastos-component-worker/src/load.rs",
        "compile",
        "compile_app",
        1,
        "inside the confined worker",
    ),
    (
        "elastos-compute/src/providers/component.rs",
        "begin_v2_join",
        "prepare",
        1,
        "inside the confined worker: an instance of a compiled app",
    ),
    (
        "elastos-compute/src/providers/component.rs",
        "start_v2_resident",
        "prepare",
        1,
        "inside the confined worker: an instance of a compiled app",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "run_v2",
        "prepare",
        1,
        "inside the confined worker: an instance of a compiled app",
    ),
    (
        "elastos-compute/src/providers/component.rs",
        "check_startable",
        "check_v2_startable",
        1,
        "test builds only: LOCAL_ENGINE",
    ),
    (
        "elastos-compute/src/providers/component.rs",
        "check_startable",
        "load_admitted_sealed",
        1,
        "called by check_admitted_app only, after the whole check",
    ),
    (
        "elastos-compute/src/providers/component.rs",
        "check_v2_startable",
        "compile_component",
        1,
        "test builds only: LOCAL_ENGINE",
    ),
    (
        "elastos-compute/src/providers/component.rs",
        "check_v2_startable",
        "prepare",
        1,
        "test builds only: LOCAL_ENGINE",
    ),
    (
        "elastos-compute/src/providers/component.rs",
        "compile_ahead",
        "prepare",
        1,
        "called by prepare_app only, after the one check",
    ),
    (
        "elastos-compute/src/providers/component.rs",
        "compile_component",
        "from_binary",
        1,
        "test builds only: LOCAL_ENGINE",
    ),
    (
        "elastos-compute/src/providers/component.rs",
        "load",
        "load_admitted",
        1,
        "passes on what the loader above it admitted",
    ),
    (
        "elastos-compute/src/providers/component.rs",
        "load_admitted",
        "load_checked",
        1,
        "passes on what the loader above it admitted",
    ),
    (
        "elastos-compute/src/providers/component.rs",
        "load_admitted_sealed",
        "load_checked",
        1,
        "passes on what the loader above it admitted",
    ),
    (
        "elastos-compute/src/providers/component.rs",
        "load_checked",
        "compile_component",
        1,
        "test builds only: LOCAL_ENGINE",
    ),
    (
        "elastos-compute/src/providers/component.rs",
        "load_checked",
        "launcher",
        2,
        "passes on what the loader above it admitted",
    ),
    (
        "elastos-compute/src/providers/component.rs",
        "load_checked",
        "prepare",
        1,
        "test builds only: LOCAL_ENGINE",
    ),
    (
        "elastos-compute/src/providers/component.rs",
        "load_checked",
        "register_worker",
        1,
        "the worker that its launcher started",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "",
        "compile_part",
        1,
        "inside the confined worker: the import",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "compile_app",
        "compile_part",
        1,
        "inside the confined worker; the part was admitted with its app",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "component_for",
        "guest_bytes",
        1,
        "inside the confined worker",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "exports_lifecycle",
        "guest_bytes",
        1,
        "inside the confined worker",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "guest_bytes",
        "from_binary",
        1,
        "inside the confined worker",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "load",
        "load_compiled",
        1,
        "inside the confined worker",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "load_compiled",
        "Component::deserialize",
        1,
        "inside the confined worker, after digest and engine match",
    ),
    (
        "elastos-compute/src/providers/component/worker.rs",
        "load_compiled",
        "Module::deserialize",
        1,
        "inside the confined worker, after digest and engine match",
    ),
    (
        "elastos-compute/src/providers/mod.rs",
        "",
        "compile_app",
        1,
        "the name the worker program uses",
    ),
    (
        "elastos-compute/src/providers/module_instantiate.rs",
        "compile_child",
        "compile_part",
        1,
        "inside the confined worker; the part was admitted with its app",
    ),
    (
        "elastos-compute/src/providers/module_instantiate.rs",
        "compile_part",
        "from_binary",
        1,
        "inside the confined worker; the part was admitted with its app",
    ),
    (
        "elastos-compute/src/providers/space_program.rs",
        "",
        "compile_part",
        1,
        "the import",
    ),
    (
        "elastos-compute/src/providers/space_program.rs",
        "new",
        "compile_part",
        1,
        "no app, and in Home itself: a WebSpace that people built, only with the owner's switch, their yes to this file and its operator's signature",
    ),
    (
        "elastos-server/src/api/agent_plane.rs",
        "app_provider",
        "app_provider",
        1,
        "builds the provider; its Runtime admits each start",
    ),
    (
        "elastos-server/src/api/agent_plane.rs",
        "listen",
        "app_provider",
        1,
        "builds the provider; its Runtime admits each start",
    ),
    (
        "elastos-server/src/api/gateway_home_apps.rs",
        "app_checker",
        "app_provider",
        1,
        "builds the provider for check_admitted_app",
    ),
    (
        "elastos-server/src/build_cmd.rs",
        "publish",
        "prepare",
        1,
        "no compiler: writes the list of the built files",
    ),
    (
        "elastos-server/src/build_list.rs",
        "save",
        "prepare",
        1,
        "no compiler: writes the list of the built files",
    ),
    (
        "elastos-server/src/dev_host.rs",
        "start",
        "prepare",
        1,
        "stage_bundle: the publisher's signature; then the gate of the start by CID",
    ),
    (
        "elastos-server/src/dev_host.rs",
        "preview_workers",
        "preview_provider",
        1,
        "builds the provider; its Runtime admits each start",
    ),
    (
        "elastos-server/src/dev_host.rs",
        "preview_workers",
        "in_workers",
        1,
        "a system without workers: refuses every app",
    ),
    (
        "elastos-server/src/main.rs",
        "app_component_provider",
        "app_provider",
        1,
        "builds the provider; its Runtime admits each start",
    ),
    (
        "elastos-server/src/main.rs",
        "app_component_provider",
        "in_workers",
        1,
        "a system without workers: refuses every app",
    ),
    (
        "elastos-server/src/runtime.rs",
        "check_admitted_app",
        "check_startable",
        1,
        "after the whole closure, asks and imports",
    ),
    (
        "elastos-server/src/runtime.rs",
        "load_dev_unsigned_component",
        "load_admitted",
        1,
        "the census of starts lists the gate of this start",
    ),
    (
        "elastos-server/src/runtime.rs",
        "prepare_app",
        "compile_ahead",
        1,
        "the one check of a start, on the bytes of the one walk",
    ),
    (
        "elastos-server/src/runtime.rs",
        "run_signer",
        "load_admitted",
        1,
        "the census of starts lists the gate of this start",
    ),
    (
        "elastos-server/src/runtime.rs",
        "start_by_bundle",
        "load_admitted",
        1,
        "the census of starts lists the gate of this start",
    ),
    (
        "elastos-server/src/runtime.rs",
        "start_by_bundle",
        "load_admitted_sealed",
        1,
        "the census of starts lists the gate of this start",
    ),
    (
        "elastos-server/src/runtime.rs",
        "start_resident_by_bundle_observed",
        "load_admitted",
        1,
        "the census of starts lists the gate of this start",
    ),
    (
        "elastos-server/src/worker_load_home.rs",
        "worker",
        "pinned_worker",
        1,
        "installed_component_digest: signed record and digest",
    ),
    (
        "elastos-server/src/worker_load_home.rs",
        "pinned_preview_worker",
        "pinned_worker",
        1,
        "an installed Home keeps the signed worker pin",
    ),
    (
        "elastos-server/src/worker_load_home.rs",
        "pinned_worker",
        "installed_component_digest",
        1,
        "admit_installed_native_component",
    ),
    (
        "elastos-server/src/worker_load_home.rs",
        "provider",
        "in_workers",
        1,
        "asks for the checked worker before each app",
    ),
    (
        "elastos-server/src/worker_load_home.rs",
        "provider",
        "launcher",
        1,
        "asks for the checked worker before each app",
    ),
    (
        "elastos-server/src/worker_load_home.rs",
        "provider",
        "preparing",
        1,
        "asks for the checked worker before each app",
    ),
    (
        "elastos-server/src/worker_load_home.rs",
        "launcher",
        "run_app",
        1,
        "an app that load_checked took; checked worker",
    ),
    (
        "elastos-server/src/worker_load_home.rs",
        "prepare",
        "compile",
        1,
        "called by compile_ahead only; checked worker",
    ),
    (
        "elastos-server/src/worker_load_home.rs",
        "run_app",
        "compile",
        1,
        "an app that load_checked took; checked worker",
    ),
    (
        "elastos-server/src/worker_load_home.rs",
        "run_app",
        "spawn_in",
        1,
        "an app that load_checked took; checked worker",
    ),
    (
        "elastos-server/src/worker_load_home.rs",
        "spawn",
        "spawn_in",
        1,
        "a worker of its own; checked worker",
    ),
    (
        "elastos-server/src/worker_load_home.rs",
        "compile",
        "spawn",
        1,
        "the two callers above; checked worker",
    ),
];

/// The names that lead to a compiler. A mention counts: a call, a path such as
/// `ComponentProvider::compile_ahead(&c, ..)`, a function passed on, an import.
/// The name of what it is called on does not matter.
const COMPILER_NAMES: &[&str] = &[
    "load_admitted",
    "load_admitted_sealed",
    "register_worker",
    "check_startable",
    "check_v2_startable",
    "compile_ahead",
    "in_workers",
    "app_provider",
    "preview_provider",
    "pinned_worker",
    "installed_component_digest",
    "run_app",
    "load_checked",
    "compile_component",
    "compile_app",
    "compile_part",
    "SpaceProgram",
    "run_v1",
    "run_v1_app",
    "run_v2_guest",
    "run_v2_app",
    "AppCode",
    "load_compiled",
    "guest_bytes",
    "from_binary",
    "from_trusted_file",
    "deserialize_file",
    "deserialize_open_file",
    "deserialize_raw",
    "precompile_component",
    "precompile_module",
    "Component::new",
    "Component::from_file",
    "Component::deserialize",
    "Module::new",
    "Module::from_file",
    "Module::deserialize",
];

/// The files that may name the engine. A renamed import of it elsewhere fails.
const ENGINE_FILES: &[&str] = &[
    "elastos-compute/src/providers/bus2_stream.rs",
    "elastos-compute/src/providers/component.rs",
    "elastos-compute/src/providers/component/access.rs",
    "elastos-compute/src/providers/component/app_bus.rs",
    "elastos-compute/src/providers/component/call.rs",
    "elastos-compute/src/providers/component/commands.rs",
    "elastos-compute/src/providers/component/desk.rs",
    "elastos-compute/src/providers/component/files.rs",
    "elastos-compute/src/providers/component/guest_clock.rs",
    "elastos-compute/src/providers/component/handles.rs",
    "elastos-compute/src/providers/component/larger.rs",
    "elastos-compute/src/providers/component/messages.rs",
    "elastos-compute/src/providers/component/people.rs",
    "elastos-compute/src/providers/component/worker.rs",
    "elastos-compute/src/providers/fuel_bucket.rs",
    "elastos-compute/src/providers/module_instantiate.rs",
    "elastos-compute/src/providers/space_program.rs",
    "elastos-abilities/src/program.rs",
];

/// The code without the white space that Rust allows around `::` and `as` and
/// before `(`, and around `.`, so that a call split over lines reads like any other.
fn tight(code: &str) -> String {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::with_capacity(code.len());
    let mut rest = code;
    while let Some(at) = rest.find(char::is_whitespace) {
        out.push_str(&rest[..at]);
        let next = rest[at..].trim_start();
        let space = &rest[at..rest.len() - next.len()];
        let ended = out.strip_suffix("as");
        let after_as = ended.is_some_and(|before| !before.ends_with(word));
        let started = next.strip_prefix("as");
        let before_as = started.is_some_and(|after| !after.starts_with(word));
        if after_as || before_as {
            out.push(' ');
        } else if !(out.ends_with("::")
            || out.ends_with('.')
            || ["::", "(", "."].iter().any(|s| next.starts_with(s)))
        {
            out.push_str(space);
        }
        rest = next;
    }
    out + rest
}

/// Every mention of a way to a compiler: (file, function, name) and how often.
fn compiler_mentions(
    sources: &BTreeMap<String, String>,
) -> BTreeMap<(String, String, String), usize> {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut found = BTreeMap::new();
    for (file, text) in sources {
        let code = tight(&code_only(text));
        let private: &[&str] = match file.as_str() {
            "elastos-server/src/worker_load_home.rs" => &[
                "compile",
                "spawn",
                "spawn_in",
                "prepare",
                "launcher",
                "preparing",
            ],
            "elastos-compute/src/providers/component.rs" => &["prepare", "launcher"],
            _ => &["prepare"],
        };
        for name in COMPILER_NAMES.iter().chain(private) {
            for (at, _) in code.match_indices(name) {
                let (before, after) = (&code[..at], &code[at + name.len()..]);
                let part = before.ends_with(word) || after.starts_with(word);
                // `Type::name`, also where it is passed on without a call.
                let of_type = before.strip_suffix("::").is_some_and(|path| {
                    let of = path.rsplit(|c| !word(c)).next().unwrap_or_default();
                    path.ends_with('>') || of.starts_with(|c: char| c.is_ascii_uppercase())
                });
                // Elsewhere a function of this name can be anything, a method not.
                let own =
                    file.starts_with("elastos-compute/") || file.ends_with("/worker_load_home.rs");
                let called = after.starts_with('(') && (own || before.ends_with('.'));
                let passed_on = own
                    && before.trim_end().ends_with(['=', '(', ','])
                    && after.starts_with([';', ')', ',']);
                let other = private.contains(name)
                    && (before.ends_with("tokio::") || !(of_type || called || passed_on));
                if part || other || before.trim_end().ends_with("fn") {
                    continue;
                }
                let key = (file.clone(), enclosing_fn(&code, at), name.to_string());
                *found.entry(key).or_default() += 1;
            }
        }
        if !ENGINE_FILES.contains(&file.as_str()) {
            if code.contains("wasmtime") {
                let key = (file.clone(), String::new(), "wasmtime".to_string());
                found.insert(key, 1);
            }
            continue;
        }
        // A file that may name the engine must not give its compiler another name.
        for name in ["Component", "Module"] {
            for (at, _) in code.match_indices(name) {
                let (before, after) = (&code[..at], &code[at + name.len()..]);
                if before.ends_with(word) || after.starts_with(word) {
                    continue;
                }
                let path = before.trim_end_matches(|c| word(c) || c == ':');
                let next = after.trim_start();
                let alias = path.trim_end().ends_with('=') && next.starts_with(';');
                let boxed = next.strip_prefix('>');
                let boxed = boxed.is_some_and(|next| next.trim_start().starts_with("::"));
                if alias || boxed || next.starts_with("as ") {
                    let label = format!("{name} under another name");
                    let key = (file.clone(), enclosing_fn(&code, at), label);
                    *found.entry(key).or_default() += 1;
                }
            }
        }
    }
    found
}

/// The sources of Home, the Runtime, the provider, the parts that describe
/// themselves and the worker program.
fn compiler_sources() -> BTreeMap<String, String> {
    sources_with(&[
        "elastos-compute/src/lib.rs",
        "elastos-abilities/src/lib.rs",
        "elastos-component-worker/src/main.rs",
    ])
}

fn listed_compiles() -> BTreeMap<(String, String, String), usize> {
    let mut listed = BTreeMap::new();
    for (file, function, name, calls, gate) in COMPILES {
        assert!(!gate.is_empty(), "{file} {function}: no gate");
        let key = (file.to_string(), function.to_string(), name.to_string());
        assert!(
            listed.insert(key, *calls).is_none(),
            "{file} {function} twice"
        );
    }
    listed
}

/// This census finds the ordinary ways to write a call. It is a search in the
/// text and not every possible one: a call through a trait, or through `Self`
/// in another `impl`, can escape it. (`let f = provider.prepare;` cannot: a
/// method is no value in Rust.) What stops an app that was not admitted is
/// the gate at each prepare, load and start, and these tests prove it:
/// `only_an_admitted_app_is_compiled_ahead`,
/// `an_offered_app_is_admitted_before_it_is_opened`,
/// `a_worker_without_its_signed_record_is_not_started` and
/// `a_component_is_refused_on_every_install_and_start_route`.
///
/// Here each caller is added to a copy of the sources, and has to be found.
#[test]
fn an_added_way_to_a_compiler_is_found() {
    let sources = compiler_sources();
    let listed = listed_compiles();
    assert_eq!(compiler_mentions(&sources), listed);
    let server = "elastos-server/src/";
    for (file, added) in [
        (
            "../../elastos-compute/src/providers/component/worker.rs",
            "Component::\n        new(&e, b);",
        ),
        (
            "../../elastos-compute/src/providers/component/worker.rs",
            "Module :: deserialize(&e, b);",
        ),
        (
            "../../elastos-compute/src/providers/component/worker.rs",
            "use wasmtime::component::Component as\n        C; C::new(&e, b);",
        ),
        (
            "../../elastos-compute/src/providers/component/worker.rs",
            "type C = wasmtime :: component :: Component; C::new(&e, b);",
        ),
        (
            "runtime.rs",
            "let f = ComponentProvider::prepare; f(&c, b, m);",
        ),
        (
            "runtime.rs",
            "let f = <dyn AppPreparer>::prepare; f(p, d, h, b, m);",
        ),
        ("runtime.rs", "provider.prepare (b, m);"),
        ("runtime.rs", "provider.\n        prepare(b, m);"),
        (
            "worker_load_home.rs",
            "let f = compile; f(h, w, n, s, m, e);",
        ),
        ("api/routes.rs", "guests.load_admitted(b, m).await;"),
        (
            "api/routes.rs",
            "guests\n    .load_admitted_sealed(b, m).await;",
        ),
        ("api/routes.rs", "x.register_worker(b, m, d);"),
        ("api/routes.rs", "x.compile_ahead(f, b, p, m);"),
        (
            "runtime.rs",
            "ComponentProvider::compile_ahead(&c, f, b, p, m);",
        ),
        (
            "runtime.rs",
            "ComponentProvider::check_startable(&c, b, m);",
        ),
        (
            "runtime.rs",
            "let f = ComponentProvider::check_startable; f(&c, b, m);",
        ),
        (
            "runtime.rs",
            "crate::setup::installed_component_digest(d, n, p);",
        ),
        ("runtime.rs", "crate::worker_load_home::app_provider(d);"),
        ("setup.rs", "Component::from_file(&e, p);"),
        ("setup.rs", "Module::from_file(&e, p);"),
        ("setup.rs", "unsafe { Component::deserialize_file(&e, p) };"),
        (
            "setup.rs",
            "use wasmtime::component::Component as C; C::new(&e, b);",
        ),
        ("worker_load_home.rs", "compile(h, w, n, s, m, e);"),
        ("worker_load_home.rs", "spawn(h, w, b, None);"),
        ("worker_load_home.rs", "spawn_in(g, h, w, b, None);"),
        (
            "../../elastos-compute/src/providers/component/worker.rs",
            "use wasmtime::component::Component as C; C::new(&e, b);",
        ),
        ("api/gateway.rs", "provider.prepare(bytes, manifest);"),
        (
            "built_webspaces/space.rs",
            "SpaceProgram::new(&sealed.wasm);",
        ),
        (
            "../../elastos-abilities/src/sandbox.rs",
            "Component::from_binary(&engine()?, program);",
        ),
        (
            "main.rs",
            "ComponentProvider::prepare(&c, bytes, manifest);",
        ),
        ("main.rs", "x\n    .prepare(bytes, manifest);"),
        (
            "../../elastos-component-worker/src/load.rs",
            "run_v1(b, &s, r);",
        ),
        (
            "../../elastos-component-worker/src/load.rs",
            "run_v1_app(c, &s, &p, r);",
        ),
        (
            "../../elastos-component-worker/src/load.rs",
            "run_v2_guest(b, &s, r);",
        ),
        (
            "../../elastos-component-worker/src/load.rs",
            "run_v2_app(c, &s, &p, r);",
        ),
        (
            "../../elastos-component-worker/src/load.rs",
            "let c = AppCode::Compiled(b, a);",
        ),
        (
            "../../elastos-compute/src/providers/component/worker.rs",
            "type C = wasmtime::component::Component; C::new(&e, b);",
        ),
        (
            "../../elastos-compute/src/providers/component/worker.rs",
            "<Component>::new(&e, b);",
        ),
        (
            "../../elastos-compute/src/providers/module_instantiate.rs",
            "use wasmtime::Module as M; M::new(&e, b);",
        ),
        (
            "../../elastos-component-worker/src/load.rs",
            "compile_app(b, m);",
        ),
        (
            "../../elastos-component-worker/src/resident.rs",
            "compile_app(b, m);",
        ),
        (
            "../../elastos-component-worker/src/main.rs",
            "compile_app(b, m);",
        ),
        (
            "../../elastos-compute/src/providers/component.rs",
            "compile_component(e, b);",
        ),
    ] {
        let file = match file.strip_prefix("../../") {
            Some(other) => other.to_string(),
            None => [server, file].concat(),
        };
        let mut changed = sources.clone();
        let text = changed
            .get_mut(&file)
            .unwrap_or_else(|| panic!("no {file}"));
        text.push_str(&format!("\nfn added_here() {{\n    {added}\n}}\n"));
        assert_ne!(compiler_mentions(&changed), listed, "{file} hides {added}");
    }
}

/// The census above follows a start. An app is also compiled ahead of a press
/// and tried before an install, and Home does both in the same worker. A new
/// way there fails this test until it is listed with its gate.
#[test]
fn every_way_to_a_compiler_is_listed_with_its_gate() {
    let found = compiler_mentions(&compiler_sources());
    let listed = listed_compiles();
    assert_eq!(found, listed, "a way to a compiler is new, moved or gone");

    // The gate itself, before the compile, in each of the functions that call one.
    let runtime = code_only(&sources_with(&[])["elastos-server/src/runtime.rs"]);
    for (function, gates, compile) in [
        (
            "prepare_app",
            &[".admit_held_folder("][..],
            ".compile_ahead(",
        ),
        (
            "check_admitted_app",
            &[
                "refuse_paid(",
                ".check_pass(",
                "validate_component_imports_for_manifest(",
            ],
            ".check_startable(",
        ),
        (
            "admit_app_install",
            &[".admit_bundle_closure("],
            ".check_admitted_app(",
        ),
        (
            "admit_app_offer",
            &[".admit_staged_bundle("],
            ".check_admitted_app(",
        ),
    ] {
        let place = |call: &str| {
            let mut at = runtime.match_indices(call).map(|(at, _)| at);
            at.find(|at| enclosing_fn(&runtime, *at) == function)
        };
        let compiled = place(compile).unwrap_or_else(|| panic!("{function}: no {compile}"));
        for gate in gates {
            assert!(
                place(gate).is_some_and(|at| at < compiled),
                "{function}: {gate}"
            );
        }
    }
    assert_eq!(runtime.matches(".check_admitted_app(").count(), 2);
}

/// Each row proves that a named check in the load's own function precedes the
/// listed load. Keep this separate from the authority label: a regular file
/// check does not establish the capsule's signing authority.
#[test]
fn census_preload_checks_run_before_their_loads() {
    let sources = production_sources();
    // The loader uses the shared admission result to compare the CID and
    // manifest before provider.load. admit_folder only returns manifest bytes.
    let required_orders = ["check_entrypoint_file(", ".admit_folder_with_signer("].map(|check| {
        (
            "elastos-server/src/serve_cmd.rs",
            "load_serve_microvm",
            check,
            "provider.load",
        )
    });

    for (file, function, check, load) in required_orders {
        let code = code_only(sources.get(file).expect("listed load source exists"));
        let check_sites: Vec<_> = code
            .match_indices(check)
            .map(|(at, _)| at)
            .filter(|&at| enclosing_fn(&code, at) == function)
            .collect();
        let load_sites: Vec<_> = code
            .match_indices(".load(")
            .map(|(at, _)| at)
            .filter(|&at| {
                enclosing_fn(&code, at) == function
                    && label_of(receiver_before(&code, at), "load") == load
            })
            .collect();
        assert_eq!(
            check_sites.len(),
            1,
            "{file}:{function}: expected one {check}"
        );
        assert_eq!(
            load_sites.len(),
            1,
            "{file}:{function}: expected one {load}"
        );
        assert!(
            check_sites[0] < load_sites[0],
            "{file}:{function}: {check} must precede {load}"
        );
    }
}

/// Every `.load`, `.start`, `.load_admitted`, `.load_admitted_sealed`,
/// `.launch_capsule` and `.register_capsule` call, and every `ProviderBridge`
/// spawn, in one file's production text.
pub(super) fn sites(file: &str, text: &str) -> Vec<Site> {
    let mut sites = Vec::new();
    let code = code_only(text);
    for parts in [LOAD_SEALED, LOAD_ADMITTED, START_RESIDENT, LOAD, START] {
        let method = joined(parts);
        let needle = [".", method.as_str(), "("].concat();
        for (at, _) in code.match_indices(&needle) {
            let receiver = receiver_before(&code, at);
            if !is_capsule_host(receiver) {
                continue;
            }
            sites.push(Site {
                file: file.to_string(),
                function: enclosing_fn(&code, at),
                label: label_of(receiver, &method),
            });
        }
    }
    for parts in [REGISTER, LAUNCH] {
        let method = joined(parts);
        let needle = [".", method.as_str(), "("].concat();
        for (at, _) in code.match_indices(&needle) {
            sites.push(Site {
                file: file.to_string(),
                function: enclosing_fn(&code, at),
                label: method.clone(),
            });
        }
    }
    let spawn = joined(SPAWN);
    for (at, _) in code.match_indices(&spawn) {
        let suffix = &code[at + spawn.len()..];
        let label = [
            "_content_block_graph",
            "_browser_engine",
            "_availability",
            "_webspace",
            "_custody",
            "_protect",
            "_tunnel",
            "_stdio",
            "_confined",
            "_media",
            "_ipfs",
            "_exit",
            "_site",
        ]
        .iter()
        .find_map(|name| {
            suffix
                .strip_prefix(name)
                .filter(|tail| tail.trim_start().starts_with('('))
                .map(|_| [spawn.as_str(), name].concat())
        })
        .unwrap_or_else(|| spawn.clone());
        sites.push(Site {
            file: file.to_string(),
            function: enclosing_fn(&code, at),
            label,
        });
    }
    for at in zero_argument_spawns(&code) {
        sites.push(Site {
            file: file.to_string(),
            function: enclosing_fn(&code, at),
            label: "spawn()".to_string(),
        });
    }
    for (needle, label) in [
        (CONFINED_EXEC, "libc::fexecve"),
        (PATH_EXEC, "libc::execve"),
    ] {
        for (at, _) in code.match_indices(&joined(needle)) {
            sites.push(Site {
                file: file.to_string(),
                function: enclosing_fn(&code, at),
                label: label.to_string(),
            });
        }
    }
    sites.extend(vm_host_tools::sites(file, text));
    sites
}

/// Keep byte positions, but remove strings and comments before looking for
/// calls or item boundaries. A quoted example cannot become a caller.
pub(super) fn code_only(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut code = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        if bytes[i..].starts_with(b"//") {
            i = line_end(bytes, i);
        } else if bytes[i..].starts_with(b"/*") {
            i += 2;
            let mut depth = 1;
            while i + 1 < bytes.len() && depth > 0 {
                if bytes[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if bytes[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
        } else {
            let raw = if bytes[i] == b'r' {
                Some(i)
            } else if bytes[i..].starts_with(b"br") {
                Some(i + 1)
            } else {
                None
            };
            let mut hashes = 0;
            if let Some(r) = raw {
                while bytes.get(r + 1 + hashes) == Some(&b'#') {
                    hashes += 1;
                }
                if bytes.get(r + 1 + hashes) == Some(&b'"') {
                    i = r + 2 + hashes;
                    while i < bytes.len() {
                        if bytes[i] == b'"'
                            && (0..hashes).all(|n| bytes.get(i + 1 + n) == Some(&b'#'))
                        {
                            i += 1 + hashes;
                            break;
                        }
                        i += 1;
                    }
                }
            }
            if i == start && (bytes[i] == b'"' || bytes[i..].starts_with(b"b\"")) {
                i += if bytes[i] == b'b' { 2 } else { 1 };
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            if i == start && bytes[i] == b'\'' {
                let close = if bytes.get(i + 1) == Some(&b'\\') {
                    i + 3
                } else {
                    i + 2
                };
                if bytes.get(close) == Some(&b'\'') {
                    i = close + 1;
                }
            }
        }
        if i == start {
            i += 1;
        } else {
            for byte in &mut code[start..i.min(bytes.len())] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
        }
    }
    String::from_utf8(code).expect("mask keeps UTF-8 positions")
}

/// A zero-argument spawn can start a host process even if its command builder
/// has an unfamiliar local name. List every such production call.
fn zero_argument_spawns(code: &str) -> Vec<usize> {
    code.match_indices(&joined(COMMAND_SPAWN))
        .map(|(at, _)| at)
        .collect()
}

/// The receivers that hold a compute provider. A new provider field named
/// `...provider` is covered without an edit here.
fn is_capsule_host(receiver: &str) -> bool {
    receiver.ends_with("provider")
        || matches!(receiver, "component" | "compute" | "vm" | "crosvm" | "vz")
}

/// The identifier before the `.` of a method call, skipping the whitespace a
/// wrapped call puts between the two.
pub(crate) fn receiver_before(text: &str, dot: usize) -> &str {
    let bytes = text.as_bytes();
    let mut end = dot;
    while end > 0 && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
        start -= 1;
    }
    &text[start..end]
}

/// The name of the nearest function above `at`.
pub(super) fn enclosing_fn(text: &str, at: usize) -> String {
    let mut end = at;
    loop {
        let start = text[..end].rfind('\n').map(|index| index + 1).unwrap_or(0);
        let line = &text[start..end];
        if !line.trim_start().starts_with("//") {
            if let Some(name) = fn_name(line) {
                return name.to_string();
            }
        }
        if start == 0 {
            return String::new();
        }
        end = start - 1;
    }
}

/// The name on a line that declares a function, when the line declares one.
fn fn_name(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let at = trimmed.find("fn ")?;
    if !fn_prefix(&trimmed[..at]) {
        return None;
    }
    let after = &trimmed[at + 3..];
    let name_end = after.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))?;
    if name_end == 0 {
        return None;
    }
    let rest = after[name_end..].trim_start();
    if rest.starts_with('(') || rest.starts_with('<') {
        Some(&after[..name_end])
    } else {
        None
    }
}

/// The qualifiers a function declaration may carry before its `fn`.
fn fn_prefix(prefix: &str) -> bool {
    let mut words = prefix.split_whitespace();
    words.all(|word| {
        word.starts_with("pub")
            || word.starts_with('"')
            || word.ends_with(')') && word.starts_with("crate")
            || matches!(word, "async" | "unsafe" | "const" | "extern" | "default")
    })
}

/// A map of every file each crate compiles for production, keyed from the
/// crates directory, with every `#[cfg(test)]` item removed.
pub(super) fn production_sources() -> BTreeMap<String, String> {
    sources_with(&[])
}

/// The same sources and those of `more` crate roots.
pub(super) fn sources_with(more: &[&str]) -> BTreeMap<String, String> {
    let crates = fs::canonicalize(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("the crates directory"),
    )
    .expect("the crates directory exists");
    // build_cmd.rs compiles the componentizer's signer through #[path].
    // Only that module has a census key outside crates/.
    const SIGNER: &str = "tools/componentize/src/sign.rs";
    let workspace = crates.parent().expect("the workspace directory");
    let mut queue = vec![
        crates.join("elastos-server/src/lib.rs"),
        crates.join("elastos-server/src/main.rs"),
        // Count the staged Runtime composition even before the installer can select it.
        crates.join("elastos-server/src/server_infra/managed.rs"),
        crates.join("elastos-runtime/src/lib.rs"),
        crates.join("elastos-provider-fence/src/lib.rs"),
        crates.join("elastos-vz/src/lib.rs"),
        crates.join("elastos-vz/src/bin/browser-vz-engine-supervisor.rs"),
        crates.join("elastos-crosvm/src/lib.rs"),
    ];
    queue.extend(more.iter().map(|root| crates.join(root)));
    let mut sources = BTreeMap::new();
    while let Some(path) = queue.pop() {
        let path = fs::canonicalize(&path).unwrap_or_else(|_| panic!("missing {}", path.display()));
        // Compare relative components so the slash-separated key is never
        // interpreted as part of a Windows verbatim path.
        let file = if path.strip_prefix(workspace).ok() == Some(Path::new(SIGNER)) {
            format!("../{SIGNER}")
        } else {
            path.strip_prefix(&crates)
                .expect("under the crates directory")
                .to_string_lossy()
                .replace('\\', "/")
        };
        if sources.contains_key(&file) {
            continue;
        }
        // A Windows checkout may use CRLF line endings; the census needles are LF.
        let raw = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
            .replace("\r\n", "\n");
        let text = without_test_items(&raw);
        queue.extend(children(&path, &text));
        sources.insert(file, text);
    }
    sources
}

#[test]
fn explicit_paths_are_native_before_the_file_lookup() {
    let dir = fs::canonicalize(env!("CARGO_MANIFEST_DIR"))
        .unwrap()
        .join("src");
    let workspace = dir.ancestors().nth(3).unwrap();
    let signer = workspace
        .join("tools")
        .join("componentize")
        .join("src")
        .join("sign.rs");
    let relative = "../../../tools/./componentize//src/sign.rs";
    assert_eq!(
        source_path(&dir, relative).unwrap().as_os_str(),
        signer.as_os_str()
    );
    let helper = dir.join("Helpers").join("myHelper").join("UPPER.rs");
    assert_eq!(
        source_path(&dir, "./Helpers//myHelper/./UPPER.rs")
            .unwrap()
            .as_os_str(),
        helper.as_os_str()
    );
    assert_eq!(source_path(&dir, "build_cmd.rs/../main.rs"), None);
}

#[test]
fn explicit_sources_stop_at_the_volume_root() {
    let signer = fs::canonicalize(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/componentize/src/sign.rs"),
    )
    .unwrap();
    let root = signer.ancestors().last().unwrap();
    let relative = Path::new("..").join(signer.strip_prefix(root).unwrap());
    assert_eq!(explicit_source(root, relative.to_str().unwrap()), None);
}

#[test]
fn explicit_sources_resolve_to_the_canonical_signer() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    // canonicalize gives us a verbatim source path on Windows.
    let from = fs::canonicalize(manifest.join("src/build_cmd.rs")).unwrap();
    let signer = fs::canonicalize(manifest.join("../../tools/componentize/src/sign.rs")).unwrap();
    let module = r#"#[path = "../../../tools/componentize/src/sign.rs"]
mod sign;"#;
    let include = r#"include!("../../../tools/componentize/src/sign.rs");"#;
    for declaration in [module, include] {
        assert_eq!(
            children(&from, declaration),
            std::slice::from_ref(&signer),
            "{declaration}"
        );
    }
}

#[test]
fn production_sources_include_the_shared_component_signer() {
    // elastos-server/src/build_cmd.rs imports this module with #[path].
    let signer = include_str!("../../../tools/componentize/src/sign.rs").replace("\r\n", "\n");
    assert_eq!(
        production_sources()["../tools/componentize/src/sign.rs"],
        without_test_items(&signer)
    );
}

/// Every module file and included file one source names.
fn children(path: &Path, text: &str) -> Vec<PathBuf> {
    let dir = path.parent().expect("a parent directory");
    let mut found = Vec::new();
    let mut path_attr: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("#[path") {
            path_attr = quoted(rest);
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with("#[") {
            continue;
        }
        if let Some(name) = module_decl(trimmed) {
            if let Some(resolved) = resolve_module(path, name, path_attr.take().as_deref()) {
                found.push(resolved);
            }
            continue;
        }
        path_attr = None;
    }
    for (at, _) in text.match_indices("include!(") {
        let rest = &text[at + "include!(".len()..];
        if let Some(relative) = quoted(rest) {
            if relative.ends_with(".rs") {
                if let Some(candidate) = explicit_source(dir, &relative) {
                    found.push(candidate);
                }
            }
        }
    }
    found
}

/// The first string literal in `rest`.
fn quoted(rest: &str) -> Option<String> {
    let open = rest.find('"')?;
    let close = rest[open + 1..].find('"')?;
    Some(rest[open + 1..open + 1 + close].to_string())
}

/// The module name on a line that declares a module file.
fn module_decl(line: &str) -> Option<&str> {
    let mut rest = line;
    while let Some(after) = rest.strip_prefix("pub") {
        let after = after.trim_start();
        let after = match after.strip_prefix('(') {
            Some(inside) => inside[inside.find(')')? + 1..].trim_start(),
            None => after,
        };
        rest = after;
    }
    let rest = rest.strip_prefix("mod ")?;
    let name = rest.trim_start();
    let end = name.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))?;
    if end == 0 || name[end..].trim_start() != ";" {
        return None;
    }
    Some(&name[..end])
}

/// A canonical Windows directory can be verbatim. Give the OS native
/// components and resolve a link before stepping to its parent.
fn source_path(dir: &Path, relative: &str) -> Option<PathBuf> {
    use std::path::Component;
    let mut path = dir.to_owned();
    for part in Path::new(relative).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if !path.is_dir() {
                    return None;
                }
                path = fs::canonicalize(path).ok()?.parent()?.to_owned();
            }
            _ => path.push(part),
        }
    }
    Some(path)
}

fn explicit_source(dir: &Path, relative: &str) -> Option<PathBuf> {
    let path = fs::canonicalize(source_path(dir, relative)?).ok()?;
    path.is_file().then_some(path)
}

/// The file a `mod name;` or `#[path]` declaration names.
fn resolve_module(from: &Path, name: &str, path_attr: Option<&str>) -> Option<PathBuf> {
    let dir = from.parent()?;
    if let Some(candidate) = path_attr.and_then(|attr| explicit_source(dir, attr)) {
        return Some(candidate);
    }
    let base = from.file_name()?.to_string_lossy();
    let root = if base == "lib.rs" || base == "main.rs" || base == "mod.rs" {
        dir.to_path_buf()
    } else {
        dir.join(base.trim_end_matches(".rs"))
    };
    let flat = root.join(format!("{name}.rs"));
    if flat.is_file() {
        return Some(flat);
    }
    let nested = root.join(name).join("mod.rs");
    if nested.is_file() {
        return Some(nested);
    }
    None
}

/// `text` with every item that carries `#[cfg(test)]` or
/// `#[cfg(all(test, ...))]` removed.
pub(super) fn without_test_items(text: &str) -> String {
    let mut out = String::new();
    let mut cursor = 0;
    for range in test_item_ranges(text) {
        out.push_str(&text[cursor..range.start]);
        cursor = range.end;
    }
    out.push_str(&text[cursor..]);
    out
}

/// Byte ranges occupied by test-only items, in source order.
pub(super) fn test_item_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let code = code_only(text);
    let mut ranges = Vec::new();
    let mut cursor = 0;
    while let Some((start, attribute_end)) = next_test_attribute(&code, cursor) {
        cursor = item_end(code.as_bytes(), attribute_end);
        ranges.push(start..cursor);
    }
    ranges
}

/// The range of the next attribute that makes its item test-only.
fn next_test_attribute(text: &str, from: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut at = from;
    while let Some(found) = text[at..].find("#[cfg(") {
        let start = at + found;
        let open = start + "#[cfg(".len();
        let mut depth = 0usize;
        let mut i = open;
        while i < bytes.len() {
            match bytes[i] {
                b'(' => depth += 1,
                b')' => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                _ => {}
            }
            i += 1;
        }
        if i < bytes.len() && bytes.get(i + 1) == Some(&b']') && test_only(&text[open..i]) {
            return Some((start, i + 2));
        }
        at = start + 1;
    }
    None
}

/// Whether a `cfg` predicate holds only in a test build.
fn test_only(expr: &str) -> bool {
    if expr == "test" {
        return true;
    }
    let Some(inner) = expr
        .strip_prefix("all(")
        .and_then(|it| it.strip_suffix(')'))
    else {
        return false;
    };
    let mut depth = 0i32;
    let mut begin = 0;
    let mut parts = Vec::new();
    for (i, c) in inner.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(inner[begin..i].trim());
                begin = i + 1;
            }
            _ => {}
        }
    }
    parts.push(inner[begin..].trim());
    parts.contains(&"test")
}

/// The index after the item that starts at `from`. A test field ends at its
/// comma; a test module ends at its matching brace. The code mask makes
/// comments and literals inert for both boundaries.
fn item_end(bytes: &[u8], from: usize) -> usize {
    let mut i = from;
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 1 < bytes.len() && bytes[i] == b'#' && bytes[i + 1] == b'[' {
            i = skip_bracketed(bytes, i + 1);
            continue;
        }
        break;
    }
    let mut parens = 0i32;
    while i < bytes.len() {
        let byte = bytes[i];
        match byte {
            b'(' | b'[' => parens += 1,
            b')' | b']' => parens -= 1,
            b'{' if parens <= 0 => return skip_braced(bytes, i),
            b';' | b',' if parens <= 0 => return i + 1,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

fn line_end(bytes: &[u8], from: usize) -> usize {
    bytes[from..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map(|offset| from + offset + 1)
        .unwrap_or(bytes.len())
}

/// The index after the `]` that closes the `[` at `open`.
fn skip_bracketed(bytes: &[u8], open: usize) -> usize {
    skip_pairs(bytes, open, b'[', b']')
}

/// The index after the `}` that closes the `{` at `open`.
fn skip_braced(bytes: &[u8], open: usize) -> usize {
    skip_pairs(bytes, open, b'{', b'}')
}

fn skip_pairs(bytes: &[u8], open: usize, left: u8, right: u8) -> usize {
    let mut depth = 0i32;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            byte if byte == left => depth += 1,
            byte if byte == right => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

#[test]
fn test_item_filter_uses_field_and_module_boundaries() {
    let source = r##"
struct Example {
    #[cfg(test)]
    test_count: usize,
    live_count: usize,
}
#[cfg(test)]
mod tests {
    // } must not close the module
    const EXAMPLE: &str = r#"{"#;
    fn hidden() { component.start_resident(&handle); }
}
fn production() { component.start_resident(&handle); }
"##;
    let filtered = without_test_items(source);
    assert!(filtered.contains("live_count: usize"));
    assert!(filtered.contains("fn production()"));
    assert!(!filtered.contains("test_count: usize"));
    assert!(!filtered.contains("fn hidden()"));
    assert_eq!(sites("sample.rs", &filtered).len(), 1);

    let sources = production_sources();
    let bridge = &sources["elastos-server/src/resource_bridge.rs"];
    assert!(bridge.contains("fn plain_output_name"));
    assert!(!bridge.contains("fn block_end"));
    assert!(!bridge.contains("test_count: usize"));
    let broker = &sources["elastos-runtime/src/provider/local_model_broker.rs"];
    assert!(!broker.contains("only_owned_engine_and_exact_route_are_forwarded"));
}

#[test]
fn census_source_cannot_supply_its_own_spawn_site() {
    let own = include_str!("start_census_tests.rs");
    assert!(sites("start_census_tests.rs", own).is_empty());
}

// The source mask removes test code, comments and literals. Count calls in the
// entire module as well as in the one body that owns each gate. This catches
// extra callers, including a qualified Runtime::load_dev_unsigned_component.
fn paid_loads_checked(code: &str) -> bool {
    let code: String = code.split_whitespace().collect();
    let body = |name: &str| {
        let start = code.find(&format!("fn{name}("))?;
        let open = start + code[start..].find('{')?;
        Some(&code[open..skip_braced(code.as_bytes(), open)])
    };
    let gate = ".enforce_capsule_access_gate(";
    let agent = "PAID_AGENT_REFUSAL";
    let access = "manifest.access.is_some()";
    let dev = "load_dev_unsigned_component(";
    let load = "load_admitted(";
    let sealed = "load_admitted_sealed(";
    let bounded = "BOUNDED_V2_REFUSAL";
    let ordered = |name, before: &str, after: &str| {
        body(name).is_some_and(|text| {
            matches!((text.find(before), text.find(after)), (Some(a), Some(b)) if a < b)
                && text.matches(after).count() == 1
        })
    };
    let signer = "run_signer";
    let resident = "start_resident_by_bundle_observed";
    let admitted = "run_local_admitted_mode";
    let bounded_start = "start_by_bundle";
    code.matches(dev).count() == 2 // definition and one call
        && code.matches(load).count() == 4
        && code.matches(sealed).count() == 1
        && ordered(admitted, access, agent)
        && ordered(admitted, agent, ".run_signer(")
        && ordered(signer, "admitted_launch&&manifest.access.is_some()", agent)
        && ordered(signer, agent, gate)
        && ordered(signer, gate, dev)
        && ordered(signer, gate, load)
        && ordered("load_dev_unsigned_component", "UnsignedCapsules::Allowed", load)
        && ordered(resident, gate, access)
        && ordered(resident, access, load)
        && ordered(bounded_start, bounded, sealed)
        && ordered(bounded_start, bounded, load)
}

#[test]
fn census_paid_loads_run_the_access_gate_before_load_admitted() {
    let sources = production_sources();
    let runtime = code_only(&sources["elastos-server/src/runtime.rs"]);
    assert!(paid_loads_checked(&runtime));
}

#[test]
fn paid_census_rejects_an_extra_unsigned_caller() {
    let sources = production_sources();
    let runtime = code_only(&sources["elastos-server/src/runtime.rs"]);
    assert!(paid_loads_checked(&runtime));
    for extra in [
        "load_dev_unsigned_component",
        "load_admitted_sealed",
        "load_admitted",
    ] {
        let planted = format!("{runtime}\nfn other() {{ self.{extra}(); }}");
        assert!(!paid_loads_checked(&planted), "{extra}");
    }
    for (name, word) in [
        ("run_local_admitted_mode", "manifest.access.is_some()"),
        ("run_local_admitted_mode", "PAID_AGENT_REFUSAL"),
        ("run_local_admitted_mode", ".run_signer("),
        ("run_signer", "admitted_launch && manifest.access.is_some()"),
        ("run_signer", "PAID_AGENT_REFUSAL"),
        ("run_signer", ".enforce_capsule_access_gate("),
        ("run_signer", "load_dev_unsigned_component("),
        ("load_dev_unsigned_component", "UnsignedCapsules::Allowed"),
        (
            "start_resident_by_bundle_observed",
            ".enforce_capsule_access_gate(",
        ),
        (
            "start_resident_by_bundle_observed",
            "manifest.access.is_some()",
        ),
        ("start_by_bundle", "BOUNDED_V2_REFUSAL"),
        ("start_by_bundle", "load_admitted_sealed("),
        ("start_by_bundle", "load_admitted("),
    ] {
        let start = runtime.find(&format!("fn {name}(")).unwrap();
        let at = start + runtime[start..].find(word).unwrap();
        let mut moved = runtime.clone();
        moved.replace_range(at..at + word.len(), "");
        moved.push_str(&format!("\nfn elsewhere() {{ {word} }}"));
        assert!(!paid_loads_checked(&moved), "{name}: {word}");
    }
}
