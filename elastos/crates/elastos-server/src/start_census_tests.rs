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
//! VM launches and native provider spawns use the `P2-2` gate phrase. Other
//! zero-argument spawns name their actual role. The list is the tree as it is
//! today; slice 5 tightens the folder gate after this one.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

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

/// The gate of the paths that B1-R does not cover yet.
const P2_2: &str = "P2-2 (not gated by B1-R yet)";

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
            "signed release closure and installed executable digest",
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
            P2_2,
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
            "elastos-server/src/api/gateway_home_terminal.rs",
            "attach_home_terminal_shell_identity",
            "libc::fexecve".to_string(),
            1,
            "P2-8 row 3: OS-owned shell held open through exec",
        ),
        place(
            "elastos-server/src/api/gateway_home_terminal.rs",
            "attach_home_terminal_shell_identity",
            "libc::execve".to_string(),
            1,
            "P2-8 row 3: OS-owned shell held open through exec",
        ),
        place(
            "elastos-server/src/setup/verified_executable.rs",
            "attach_std",
            "libc::fexecve".to_string(),
            1,
            "held descriptor; signed release or explicit source Home dev image",
        ),
        place(
            "elastos-server/src/carrier.rs",
            "start_carrier_node_with_network",
            "spawn()".to_string(),
            1,
            "Carrier network router; outside capsule start",
        ),
        place(
            "elastos-server/src/main.rs",
            "serve_web_capsule",
            "spawn()".to_string(),
            1,
            "shell capsule: verified installed binary; P2-2",
        ),
        place(
            "elastos-server/src/serve_cmd.rs",
            "run_serve",
            "spawn()".to_string(),
            1,
            "shell capsule: verified installed binary; P2-2",
        ),
        place(
            "elastos-server/src/setup/browser_linux.rs",
            "run_host_command",
            "spawn()".to_string(),
            1,
            "Browser setup helper; outside capsule start",
        ),
        place(
            "elastos-server/src/update_controller/child.rs",
            "spawn_inner",
            "spawn()".to_string(),
            1,
            "held signed executable and owned update child process",
        ),
        place(
            "elastos-server/src/api/gateway_home_terminal.rs",
            "start_home_terminal_session",
            "spawn()".to_string(),
            1,
            "terminal start: policy and host binding checked at process gate",
        ),
        place(
            "elastos-server/src/main.rs",
            "open_browser",
            "spawn()".to_string(),
            2,
            "OS URL opener; no capsule starts",
        ),
        place(
            "elastos-server/src/protected_content_config.rs",
            "provision_custody_node_with_installed_provider",
            "spawn()".to_string(),
            1,
            "provisioning: verified custody provider binary",
        ),
        place(
            "elastos-server/src/publish.rs",
            "start",
            "spawn()".to_string(),
            1,
            "publication model import provider; outside capsule start",
        ),
        place(
            "elastos-server/src/runtime_control.rs",
            "ensure_managed_runtime",
            "spawn()".to_string(),
            1,
            "signed release binary held at start; source Home dev_mode = true",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "spawn_browser_local_exit",
            "spawn()".to_string(),
            1,
            "Browser local Exit helper; outside capsule start",
        ),
        place(
            "elastos-server/src/setup.rs",
            "probe_arm64_model_engine",
            "spawn()".to_string(),
            1,
            "setup compatibility probe; outside capsule start",
        ),
        place(
            "elastos-server/src/setup/browser_config.rs",
            "generate_with_migration",
            "spawn()".to_string(),
            1,
            "Browser config generator; outside capsule start",
        ),
        place(
            "elastos-server/src/setup/browser_config.rs",
            "probe_native_host",
            "spawn()".to_string(),
            1,
            "Browser host capability probe; outside capsule start",
        ),
        place(
            "elastos-server/src/update.rs",
            "verify_installed_binary_version",
            "spawn()".to_string(),
            1,
            "update version probe; outside capsule start",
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
            P2_2,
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
            // Upstream 2.0.2 removed the four legacy drm, rights, key and
            // decrypt starts here.
            8,
            P2_2,
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "spawn_allow_listed_provider",
            spawn.clone(),
            2,
            "localhost, object, chain path allow-list; Windows P2-11 parked",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "start_did_provider",
            [spawn.as_str(), "_confined"].concat(),
            1,
            "DID: admitted binary and confined storage",
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "register_ipfs_provider_plane_with_role",
            spawn.clone(),
            1,
            P2_2,
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "register_availability_provider_plane",
            spawn.clone(),
            1,
            P2_2,
        ),
        place(
            "elastos-server/src/server_infra.rs",
            "register_chain_provider_plane",
            spawn.clone(),
            1,
            P2_2,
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
            "start_wallet_provider",
            [spawn.as_str(), "_confined"].concat(),
            1,
            "Wallet: admitted binary, OS gate, confined storage",
        ),
        // Upstream 2.0.2 moved these starts to protected_content_runtime/custody.rs.
        place(
            "elastos-server/src/protected_content_runtime/custody.rs",
            "spawn_custody_provider",
            spawn.clone(),
            1,
            P2_2,
        ),
        place(
            "elastos-server/src/protected_content_runtime/custody.rs",
            "register_protect_provider",
            spawn.clone(),
            1,
            P2_2,
        ),
        place(
            "elastos-server/src/protected_content_runtime/custody.rs",
            "register_protected_content_decrypt_provider",
            spawn.clone(),
            1,
            P2_2,
        ),
        place(
            "elastos-server/src/public_ipfs_store.rs",
            "launch_public_provider",
            spawn.clone(),
            1,
            P2_2,
        ),
        place(
            "elastos-server/src/main.rs",
            "get_operator_ipfs_bridge",
            spawn.clone(),
            1,
            P2_2,
        ),
        place(
            "elastos-server/src/main.rs",
            "get_content_registry_with_local_ipfs_backend",
            spawn.clone(),
            1,
            P2_2,
        ),
        place(
            "elastos-server/src/main.rs",
            "get_tunnel_bridge",
            spawn.clone(),
            1,
            P2_2,
        ),
        place(
            "elastos-server/src/gateway_cmd.rs",
            "register_installed_ipfs_provider",
            spawn.clone(),
            1,
            P2_2,
        ),
        place(
            "elastos-server/src/site_cmd.rs",
            "get_site_bridge",
            spawn.clone(),
            1,
            P2_2,
        ),
        place(
            "elastos-server/src/site_cmd.rs",
            "get_tunnel_bridge",
            spawn.clone(),
            1,
            P2_2,
        ),
        place(
            "elastos-server/src/webspace_cmd.rs",
            "spawn_webspace_bridge",
            spawn.clone(),
            1,
            P2_2,
        ),
    ];
    for command in vm_host_tools::COMMANDS {
        listed.push(place(
            command.file,
            command.function,
            command.label.into(),
            1,
            if command.function == "backend_command" {
                "unchecked vhost-device-vsock payload inside fixed /usr/bin/bwrap"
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
        "P2-2",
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
        "P2-2",
    ));
    listed.push(place(
        "elastos-vz/src/provider.rs",
        "start",
        "vm.start".into(),
        1,
        "P2-2",
    ));
    listed
}

#[test]
fn backend_command_names_its_unchecked_payload_gate() {
    let rows = places();
    let row = rows
        .iter()
        .find(|row| row.function == "backend_command")
        .unwrap();
    assert_eq!(
        row.gate,
        "unchecked vhost-device-vsock payload inside fixed /usr/bin/bwrap"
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
    let confined_spawn = [spawn.as_str(), "_confined"].concat();
    for (at, _) in code.match_indices(&spawn) {
        let suffix = &code[at + spawn.len()..];
        let label = if suffix
            .strip_prefix("_confined")
            .is_some_and(|tail| tail.trim_start().starts_with('('))
        {
            confined_spawn.clone()
        } else {
            spawn.clone()
        };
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

/// Production sources reachable via `mod` and `include!` from `roots`, keyed
/// relative to `base` (with `/` separators), with every `#[cfg(test)]` item
/// removed before child declarations are resolved.
pub(super) fn production_sources_from(
    base: &Path,
    roots: Vec<PathBuf>,
) -> BTreeMap<String, String> {
    let base = fs::canonicalize(base).unwrap_or_else(|_| panic!("missing {}", base.display()));
    let mut queue: Vec<(PathBuf, ModDir)> = roots
        .into_iter()
        .map(|root| {
            let beside = matches!(
                root.file_name().and_then(|name| name.to_str()),
                Some("lib.rs" | "main.rs" | "mod.rs")
            );
            (
                root,
                if beside {
                    ModDir::Beside
                } else {
                    ModDir::Either
                },
            )
        })
        .collect();
    let mut sources = BTreeMap::new();
    while let Some((path, kind)) = queue.pop() {
        let path = fs::canonicalize(&path).unwrap_or_else(|_| panic!("missing {}", path.display()));
        let file = path
            .strip_prefix(&base)
            .unwrap_or_else(|_| panic!("{} outside {}", path.display(), base.display()))
            .to_string_lossy()
            .replace('\\', "/");
        if sources.contains_key(&file) {
            continue;
        }
        // A Windows checkout may use CRLF line endings; the census needles are LF.
        let raw = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
            .replace("\r\n", "\n");
        let text = without_test_items(&raw);
        queue.extend(children(&path, kind, &text));
        sources.insert(file, text);
    }
    sources
}

/// A map of every file each crate compiles for production, keyed from the
/// crates directory, with every `#[cfg(test)]` item removed.
pub(super) fn production_sources() -> BTreeMap<String, String> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the crates directory");
    let roots = vec![
        crates.join("elastos-server/src/lib.rs"),
        crates.join("elastos-server/src/main.rs"),
        // Count the staged Runtime composition even before the installer can select it.
        crates.join("elastos-server/src/server_infra/managed.rs"),
        crates.join("elastos-runtime/src/lib.rs"),
        crates.join("elastos-vz/src/lib.rs"),
        crates.join("elastos-vz/src/bin/browser-vz-engine-supervisor.rs"),
        crates.join("elastos-crosvm/src/lib.rs"),
    ];
    production_sources_from(crates, roots)
}

/// Where the `mod name;` children of one source file live.
#[derive(Clone, Copy)]
enum ModDir {
    /// `lib.rs`, `main.rs` and `mod.rs`: beside the file.
    Beside,
    /// Any other module file: in a folder named after the file.
    Nested,
    /// A root with another name, a `#[path]` target or an included file:
    /// both folders are read and every file that exists is counted.
    Either,
}

/// Every module file and included file one source names.
fn children(path: &Path, kind: ModDir, text: &str) -> Vec<(PathBuf, ModDir)> {
    // `code_only` keeps byte positions, so a `mod` or `include!` inside a
    // comment or string is ignored. Discovering modules on unmasked text
    // fails `production_sources_from_ignores_mod_decl_in_comment_or_string`.
    let code = code_only(text);
    let mut found = module_children(path, kind, text, &code);
    found.extend(
        include_children(path, text, &code)
            .into_iter()
            .map(|file| (file, ModDir::Either)),
    );
    found
}

/// Every file module `text` declares. `mod` is read as a keyword anywhere in
/// code, so an attribute or another item on the same line, or a line break
/// inside the declaration, cannot hide a file. A file module inside an inline
/// module resolves under that module's folder, and `#[cfg_attr(.., path)]`
/// alternatives are all read. A `mod` this walk cannot read panics. Going back
/// to the line walk fails `production_sources_from_follows_every_mod_form`.
fn module_children(path: &Path, kind: ModDir, text: &str, code: &str) -> Vec<(PathBuf, ModDir)> {
    let bytes = code.as_bytes();
    let mut found = Vec::new();
    // One entry per open brace: the inline module it opens, if any.
    let mut scopes: Vec<Option<String>> = Vec::new();
    let mut opens_module = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => scopes.push(opens_module.take()),
            b'}' => {
                scopes.pop();
            }
            b'm' if keyword_at(code, i, "mod") => {
                let name_at = skip_space(bytes, i + "mod".len());
                let Some(name_end) = ident_end(bytes, name_at) else {
                    unparsed_module(path, code, i);
                };
                let name = &code[name_at..name_end];
                let after = skip_space(bytes, name_end);
                let (path_attr, cfg_paths) = module_path_attributes(text, code, i);
                match bytes.get(after) {
                    Some(b'{') if path_attr.is_none() && cfg_paths.is_empty() => {
                        opens_module = Some(name.to_string());
                    }
                    Some(b';') => {
                        let inline: Vec<&str> =
                            scopes.iter().flatten().map(String::as_str).collect();
                        found.extend(resolve_module_files(
                            path,
                            kind,
                            &inline,
                            name,
                            path_attr.as_deref(),
                            &cfg_paths,
                        ));
                    }
                    _ => unparsed_module(path, code, i),
                }
                i = after;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    found
}

fn unparsed_module(path: &Path, code: &str, at: usize) -> ! {
    let line = code[..at].matches('\n').count() + 1;
    panic!("unparsed module declaration at {}:{line}", path.display())
}

/// True when `word` starts at `at` as a whole keyword, not part of a longer
/// or raw (`r#`) identifier.
fn keyword_at(code: &str, at: usize, word: &str) -> bool {
    let bytes = code.as_bytes();
    let end = at + word.len();
    code[at..].starts_with(word)
        && (at == 0 || (!is_ident_byte(bytes[at - 1]) && !code[..at].ends_with("r#")))
        && bytes.get(end).is_none_or(|byte| !is_ident_byte(*byte))
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn skip_space(bytes: &[u8], mut at: usize) -> usize {
    while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
        at += 1;
    }
    at
}

/// The end of the identifier that starts at `at`.
fn ident_end(bytes: &[u8], at: usize) -> Option<usize> {
    let first = *bytes.get(at)?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    let mut end = at + 1;
    while bytes.get(end).copied().is_some_and(is_ident_byte) {
        end += 1;
    }
    Some(end)
}

/// The `#[path]` value and every `#[cfg_attr(.., path = ..)]` value on the
/// item whose `mod` keyword is at `mod_at`. Visibility and every outer
/// attribute before the keyword are read, on any line.
fn module_path_attributes(text: &str, code: &str, mod_at: usize) -> (Option<String>, Vec<String>) {
    let bytes = code.as_bytes();
    let mut end = code[..mod_at].trim_end().len();
    if code[..end].ends_with(')') {
        if let Some(open) = matching_open(bytes, end - 1, b'(', b')') {
            if code[..open].trim_end().ends_with("pub") {
                end = code[..open].trim_end().len() - "pub".len();
            }
        }
    } else if code[..end].ends_with("pub") && (end == 3 || !is_ident_byte(bytes[end - 4])) {
        end -= "pub".len();
    }
    let mut path_attr = None;
    let mut cfg_paths = Vec::new();
    loop {
        end = code[..end].trim_end().len();
        if !code[..end].ends_with(']') {
            break;
        }
        let Some(open) = matching_open(bytes, end - 1, b'[', b']') else {
            break;
        };
        if open == 0 || bytes[open - 1] != b'#' {
            break;
        }
        attribute_paths(
            &text[open + 1..end - 1],
            false,
            &mut path_attr,
            &mut cfg_paths,
        );
        end = open - 1;
    }
    (path_attr, cfg_paths)
}

/// The index of the opener that matches the closer at `close_at`.
fn matching_open(bytes: &[u8], close_at: usize, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = close_at + 1;
    while i > 0 {
        i -= 1;
        if bytes[i] == close {
            depth += 1;
        } else if bytes[i] == open {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// Record a `path = ".."` attribute, or each one inside `cfg_attr`.
fn attribute_paths(
    attr: &str,
    conditional: bool,
    path_attr: &mut Option<String>,
    cfg_paths: &mut Vec<String>,
) {
    let attr = attr.trim();
    if let Some(rest) = attr.strip_prefix("path") {
        let Some(value) = rest.trim_start().strip_prefix('=') else {
            return;
        };
        let value = include_literal(value)
            .unwrap_or_else(|| panic!("unresolved module path attribute: {attr}"));
        if conditional {
            cfg_paths.push(value);
        } else {
            *path_attr = Some(value);
        }
        return;
    }
    let Some(inner) = attr
        .strip_prefix("cfg_attr")
        .map(str::trim_start)
        .and_then(|rest| rest.strip_prefix('('))
        .and_then(|rest| rest.strip_suffix(')'))
    else {
        return;
    };
    for part in top_level_parts(inner).into_iter().skip(1) {
        attribute_paths(part, true, path_attr, cfg_paths);
    }
}

/// `text` split at commas outside brackets and string literals.
fn top_level_parts(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut in_string = false;
    let mut begin = 0;
    for (i, c) in text.char_indices() {
        match c {
            '"' => in_string = !in_string,
            '(' | '[' if !in_string => depth += 1,
            ')' | ']' if !in_string => depth -= 1,
            ',' if !in_string && depth == 0 => {
                parts.push(&text[begin..i]);
                begin = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[begin..]);
    parts
}

/// Every file a `mod name;` declaration can load. A declared file that is
/// not on disk panics, so a production module never drops out silently.
fn resolve_module_files(
    from: &Path,
    kind: ModDir,
    inline: &[&str],
    name: &str,
    path_attr: Option<&str>,
    cfg_paths: &[String],
) -> Vec<(PathBuf, ModDir)> {
    let dir = from.parent().expect("a parent directory");
    let stem = from.file_stem().expect("a file name");
    let folders = match kind {
        ModDir::Beside => vec![dir.to_path_buf()],
        ModDir::Nested => vec![dir.join(stem)],
        ModDir::Either => vec![dir.to_path_buf(), dir.join(stem)],
    };
    let folders: Vec<PathBuf> = folders
        .into_iter()
        .map(|folder| inline.iter().fold(folder, |acc, module| acc.join(module)))
        .collect();
    let mut out = Vec::new();
    for relative in path_attr
        .into_iter()
        .chain(cfg_paths.iter().map(String::as_str))
    {
        // Outside an inline module a path is relative to the file's folder.
        let bases = if inline.is_empty() {
            vec![dir.to_path_buf()]
        } else {
            folders.clone()
        };
        let files: Vec<PathBuf> = bases
            .iter()
            .map(|base| base.join(relative))
            .filter(|file| file.is_file())
            .collect();
        if files.is_empty() {
            panic!(
                "missing module {name} at {relative} declared in {}",
                from.display()
            );
        }
        out.extend(files.into_iter().map(|file| (file, ModDir::Either)));
    }
    if path_attr.is_none() {
        let mut default = Vec::new();
        for folder in &folders {
            let flat = folder.join(format!("{name}.rs"));
            if flat.is_file() {
                default.push((flat, ModDir::Nested));
            }
            let nested = folder.join(name).join("mod.rs");
            if nested.is_file() {
                default.push((nested, ModDir::Beside));
            }
        }
        if default.is_empty() && cfg_paths.is_empty() {
            panic!("missing module {name} declared in {}", from.display());
        }
        out.extend(default);
    }
    out
}

/// Every file an `include!` in `code` names.
fn include_children(path: &Path, text: &str, code: &str) -> Vec<PathBuf> {
    let dir = path.parent().expect("a parent directory");
    let mut found = Vec::new();
    // A computed production include fails closed. Brace and bracket
    // delimiters are valid Rust. Deleting this walk fails
    // `production_sources_from_follows_brace_and_bracket_include` and
    // `production_sources_from_panics_on_unresolved_include`.
    let mut search_from = 0;
    while let Some(rel) = code[search_from..].find("include!") {
        let at = search_from + rel;
        if at > 0 {
            let prev = code.as_bytes()[at - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' {
                search_from = at + "include!".len();
                continue;
            }
        }
        let mut cursor = at + "include!".len();
        let bytes = code.as_bytes();
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        let Some(close_at) = include_delimiter_close(bytes, cursor) else {
            panic!("unresolved include in {}", path.display());
        };
        let rest = &text[cursor + 1..close_at];
        let Some(relative) = include_literal(rest) else {
            panic!("unresolved include in {}", path.display());
        };
        let candidate = dir.join(&relative);
        if !candidate.is_file() {
            panic!(
                "missing include {} from {}",
                candidate.display(),
                path.display()
            );
        }
        found.push(candidate);
        search_from = close_at + 1;
    }
    found
}

/// The closing delimiter of an `include!` invocation, or `None` when the
/// opener is missing or unmatched.
fn include_delimiter_close(bytes: &[u8], open_at: usize) -> Option<usize> {
    let open = *bytes.get(open_at)?;
    let close = match open {
        b'(' => b')',
        b'{' => b'}',
        b'[' => b']',
        _ => return None,
    };
    let mut depth = 0i32;
    let mut i = open_at;
    while i < bytes.len() {
        match bytes[i] {
            byte if byte == open => depth += 1,
            byte if byte == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// A literal path argument of `include!`, or `None` when the path is computed.
fn include_literal(rest: &str) -> Option<String> {
    let trimmed = rest.trim();
    if let Some(after_open) = trimmed.strip_prefix('"') {
        let close = after_open.find('"')?;
        if !after_open[close + 1..].trim().is_empty() {
            return None;
        }
        return Some(after_open[..close].to_string());
    }
    let raw = trimmed.strip_prefix('r')?;
    let mut hashes = 0usize;
    let raw_bytes = raw.as_bytes();
    while raw_bytes.get(hashes) == Some(&b'#') {
        hashes += 1;
    }
    if raw_bytes.get(hashes) != Some(&b'"') {
        return None;
    }
    let body = &raw[hashes + 1..];
    let close = format!("\"{}", "#".repeat(hashes));
    let end = body.find(&close)?;
    if !body[end + close.len()..].trim().is_empty() {
        return None;
    }
    Some(body[..end].to_string())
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
