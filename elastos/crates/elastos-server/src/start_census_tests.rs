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
    walk_sources(base, roots, true)
}

/// Every source reachable from `roots` when test items are kept: the
/// production files plus those only a `#[cfg(test)]` item declares. The
/// census completeness check uses it to tell a test-only file from a file
/// the walk missed.
pub(super) fn declared_sources_from(base: &Path, roots: Vec<PathBuf>) -> BTreeMap<String, String> {
    walk_sources(base, roots, false)
}

fn walk_sources(base: &Path, roots: Vec<PathBuf>, strip_tests: bool) -> BTreeMap<String, String> {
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
        let Ok(relative) = path.strip_prefix(&base) else {
            // Only test code may reach outside the census base: the
            // completeness check needs nothing from there.
            if strip_tests {
                panic!("{} outside {}", path.display(), base.display());
            }
            continue;
        };
        let file = relative.to_string_lossy().replace('\\', "/");
        if sources.contains_key(&file) {
            continue;
        }
        // A Windows checkout may use CRLF line endings; the census needles are LF.
        let raw = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
            .replace("\r\n", "\n");
        let text = if strip_tests {
            without_test_items(&raw)
        } else {
            raw
        };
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
    production_sources_from(crates, start_census_roots(crates))
}

/// The library and binary roots the start census walks from.
pub(super) fn start_census_roots(crates: &Path) -> Vec<PathBuf> {
    vec![
        crates.join("elastos-server/src/lib.rs"),
        crates.join("elastos-server/src/main.rs"),
        // Count the staged Runtime composition even before the installer can select it.
        crates.join("elastos-server/src/server_infra/managed.rs"),
        crates.join("elastos-runtime/src/lib.rs"),
        crates.join("elastos-vz/src/lib.rs"),
        crates.join("elastos-vz/src/bin/browser-vz-engine-supervisor.rs"),
        crates.join("elastos-crosvm/src/lib.rs"),
    ]
}

/// One Rust token. Comments are dropped and whitespace is gone, so nothing
/// between two tokens can change what the walk sees. String literals keep
/// their value; other literals and lifetimes are `Other`.
#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    /// `r#name`, held without the `r#`. It is never a keyword.
    RawIdent(String),
    Punct(char),
    Str(String),
    Other,
}

#[derive(Clone, Debug)]
struct Token {
    tok: Tok,
    line: usize,
}

/// `text` as tokens. Every recognition and every parse in the module walk
/// reads only these tokens, never the source text. Recognising on masked
/// text but parsing the original text let a comment inside
/// `#[cfg_attr(.., path = ..)]` hide a file; that fails
/// `production_sources_from_reads_attributes_as_tokens`.
fn rust_tokens(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut line = 1;
    let mut i = 0;
    let at = |i: usize| chars.get(i).copied();
    while i < chars.len() {
        let c = chars[i];
        let start_line = line;
        if c == '\n' {
            line += 1;
            i += 1;
            continue;
        }
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '/' && at(i + 1) == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && at(i + 1) == Some('*') {
            let mut depth = 0usize;
            while i < chars.len() {
                if chars[i] == '/' && at(i + 1) == Some('*') {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && at(i + 1) == Some('/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    if chars[i] == '\n' {
                        line += 1;
                    }
                    i += 1;
                }
            }
            continue;
        }
        // String-like literals, with their optional `b`, `c` or `r` prefix.
        let (prefix, raw) = match (c, at(i + 1), at(i + 2)) {
            ('r', Some('"' | '#'), _) => (1, true),
            ('b' | 'c', Some('r'), Some('"' | '#')) => (2, true),
            ('b' | 'c', Some('"'), _) => (1, false),
            ('"', _, _) => (0, false),
            _ => (usize::MAX, false),
        };
        if prefix != usize::MAX {
            let mut j = i + prefix;
            let mut hashes = 0;
            if raw {
                while at(j) == Some('#') {
                    hashes += 1;
                    j += 1;
                }
            }
            if at(j) == Some('"') {
                let (value, end) = string_body(&chars, j + 1, raw, hashes);
                line += chars[i..end].iter().filter(|ch| **ch == '\n').count();
                let tok = if c == '"' || c == 'r' {
                    Tok::Str(value)
                } else {
                    Tok::Other
                };
                tokens.push(Token {
                    tok,
                    line: start_line,
                });
                i = end;
                continue;
            }
        }
        if c == '\'' {
            // A char literal is `'x'` or `'\..'`; anything else is a lifetime.
            let end = if at(i + 1) == Some('\\') {
                // Skip the backslash and the escaped character, so `'\''`
                // ends at its last quote.
                let mut j = i + 3;
                while j < chars.len() && chars[j] != '\'' {
                    j += 1;
                }
                j + 1
            } else if at(i + 2) == Some('\'') {
                i + 3
            } else {
                let mut j = i + 1;
                while at(j).is_some_and(|ch| ch.is_alphanumeric() || ch == '_') {
                    j += 1;
                }
                j.max(i + 1)
            };
            tokens.push(Token {
                tok: Tok::Other,
                line: start_line,
            });
            i = end;
            continue;
        }
        if c == 'b' && at(i + 1) == Some('\'') {
            let mut j = i + 2;
            if at(j) == Some('\\') {
                j += 2;
            }
            while j < chars.len() && chars[j] != '\'' {
                j += 1;
            }
            tokens.push(Token {
                tok: Tok::Other,
                line: start_line,
            });
            i = j + 1;
            continue;
        }
        let ident_start = |ch: char| ch.is_alphabetic() || ch == '_';
        let ident_rest = |ch: char| ch.is_alphanumeric() || ch == '_';
        if c == 'r' && at(i + 1) == Some('#') && at(i + 2).is_some_and(ident_start) {
            let mut j = i + 2;
            while at(j).is_some_and(ident_rest) {
                j += 1;
            }
            tokens.push(Token {
                tok: Tok::RawIdent(chars[i + 2..j].iter().collect()),
                line: start_line,
            });
            i = j;
            continue;
        }
        if ident_start(c) {
            let mut j = i;
            while at(j).is_some_and(ident_rest) {
                j += 1;
            }
            tokens.push(Token {
                tok: Tok::Ident(chars[i..j].iter().collect()),
                line: start_line,
            });
            i = j;
            continue;
        }
        if c.is_ascii_digit() {
            let mut j = i;
            while at(j).is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
                || (at(j) == Some('.') && at(j + 1).is_some_and(|ch| ch.is_ascii_digit()))
            {
                j += 1;
            }
            tokens.push(Token {
                tok: Tok::Other,
                line: start_line,
            });
            i = j;
            continue;
        }
        tokens.push(Token {
            tok: Tok::Punct(c),
            line: start_line,
        });
        i += 1;
    }
    tokens
}

/// The value of a string literal whose body starts at `from`, and the index
/// just past its closing quote (and hashes).
fn string_body(chars: &[char], from: usize, raw: bool, hashes: usize) -> (String, usize) {
    let mut value = String::new();
    let mut j = from;
    while j < chars.len() {
        let ch = chars[j];
        if ch == '"' && (0..hashes).all(|n| chars.get(j + 1 + n) == Some(&'#')) {
            return (value, j + 1 + hashes);
        }
        if ch == '\\' && !raw {
            match chars.get(j + 1) {
                Some('n') => value.push('\n'),
                Some('t') => value.push('\t'),
                Some('r') => value.push('\r'),
                Some('0') => value.push('\0'),
                Some('\n') => {
                    j += 2;
                    while chars.get(j).is_some_and(|c| c.is_whitespace()) {
                        j += 1;
                    }
                    continue;
                }
                Some(other) => value.push(*other),
                None => {}
            }
            j += 2;
            continue;
        }
        value.push(ch);
        j += 1;
    }
    (value, chars.len())
}

fn is_punct(tokens: &[Token], at: usize, c: char) -> bool {
    tokens.get(at).is_some_and(|t| t.tok == Tok::Punct(c))
}

fn is_ident(tokens: &[Token], at: usize, word: &str) -> bool {
    tokens
        .get(at)
        .is_some_and(|t| matches!(&t.tok, Tok::Ident(name) if name == word))
}

/// The index of the token that closes the bracket opened at `open`.
fn closing_token(tokens: &[Token], open: usize) -> Option<usize> {
    let (opener, closer) = match tokens.get(open)?.tok {
        Tok::Punct('(') => ('(', ')'),
        Tok::Punct('[') => ('[', ']'),
        Tok::Punct('{') => ('{', '}'),
        _ => return None,
    };
    let mut depth = 0usize;
    for (i, token) in tokens.iter().enumerate().skip(open) {
        if token.tok == Tok::Punct(opener) {
            depth += 1;
        } else if token.tok == Tok::Punct(closer) {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// The index of the token that opens the bracket closed at `close`.
fn opening_token(tokens: &[Token], close: usize) -> Option<usize> {
    let (opener, closer) = match tokens.get(close)?.tok {
        Tok::Punct(')') => ('(', ')'),
        Tok::Punct(']') => ('[', ']'),
        Tok::Punct('}') => ('{', '}'),
        _ => return None,
    };
    let mut depth = 0usize;
    for i in (0..=close).rev() {
        if tokens[i].tok == Tok::Punct(closer) {
            depth += 1;
        } else if tokens[i].tok == Tok::Punct(opener) {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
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

/// Every module file and included file one source names, read from its
/// tokens.
fn children(path: &Path, kind: ModDir, text: &str) -> Vec<(PathBuf, ModDir)> {
    let tokens = rust_tokens(text);
    let mut found = module_children(path, kind, &tokens);
    found.extend(
        include_children(path, &tokens)
            .into_iter()
            .map(|file| (file, ModDir::Either)),
    );
    found
}

/// Every file module the tokens declare. The `mod` keyword is a token, so an
/// attribute or another item on the same line, a line break or a comment
/// cannot hide a file. A file module inside an inline module resolves under
/// that module's folder, and `#[cfg_attr(.., path)]` alternatives are all
/// read. A `mod` this walk cannot read panics. Going back to the line walk
/// fails `production_sources_from_follows_every_mod_form`.
fn module_children(path: &Path, kind: ModDir, tokens: &[Token]) -> Vec<(PathBuf, ModDir)> {
    let mut found = Vec::new();
    // One entry per open brace: the inline module it opens, if any.
    let mut scopes: Vec<Option<String>> = Vec::new();
    let mut opens_module = None;
    for (i, token) in tokens.iter().enumerate() {
        match &token.tok {
            Tok::Punct('{') => scopes.push(opens_module.take()),
            Tok::Punct('}') => {
                scopes.pop();
            }
            Tok::Ident(word) if word == "mod" => {
                let name = match tokens.get(i + 1).map(|t| &t.tok) {
                    Some(Tok::Ident(name) | Tok::RawIdent(name)) => name.clone(),
                    _ => unparsed_module(path, token.line),
                };
                let (path_attr, cfg_paths) = module_path_attributes(path, tokens, i);
                if is_punct(tokens, i + 2, '{') && path_attr.is_none() && cfg_paths.is_empty() {
                    opens_module = Some(name);
                } else if is_punct(tokens, i + 2, ';') {
                    let inline: Vec<&str> = scopes.iter().flatten().map(String::as_str).collect();
                    found.extend(resolve_module_files(
                        path,
                        kind,
                        &inline,
                        &name,
                        path_attr.as_deref(),
                        &cfg_paths,
                    ));
                } else {
                    unparsed_module(path, token.line);
                }
            }
            _ => {}
        }
    }
    found
}

fn unparsed_module(path: &Path, line: usize) -> ! {
    panic!("unparsed module declaration at {}:{line}", path.display())
}

/// The `#[path]` value and every `#[cfg_attr(.., path = ..)]` value on the
/// item whose `mod` keyword is token `mod_at`. Visibility and every outer
/// attribute before the keyword are read as tokens.
fn module_path_attributes(
    path: &Path,
    tokens: &[Token],
    mod_at: usize,
) -> (Option<String>, Vec<String>) {
    let mut end = mod_at;
    if end > 0 && is_punct(tokens, end - 1, ')') {
        if let Some(open) = opening_token(tokens, end - 1) {
            if open > 0 && is_ident(tokens, open - 1, "pub") {
                end = open - 1;
            }
        }
    } else if end > 0 && is_ident(tokens, end - 1, "pub") {
        end -= 1;
    }
    let mut path_attr = None;
    let mut cfg_paths = Vec::new();
    while end > 0 && is_punct(tokens, end - 1, ']') {
        let Some(open) = opening_token(tokens, end - 1) else {
            break;
        };
        if open == 0 || !is_punct(tokens, open - 1, '#') {
            break;
        }
        attribute_paths(
            path,
            &tokens[open + 1..end - 1],
            false,
            &mut path_attr,
            &mut cfg_paths,
        );
        end = open - 1;
    }
    (path_attr, cfg_paths)
}

/// Record a `path = ".."` attribute, or each one inside `cfg_attr`.
fn attribute_paths(
    path: &Path,
    attr: &[Token],
    conditional: bool,
    path_attr: &mut Option<String>,
    cfg_paths: &mut Vec<String>,
) {
    if is_ident(attr, 0, "path") {
        let value = match (attr.get(1).map(|t| &t.tok), attr.get(2).map(|t| &t.tok)) {
            (Some(Tok::Punct('=')), Some(Tok::Str(value))) if attr.len() == 3 => value.clone(),
            _ => panic!("unresolved module path attribute in {}", path.display()),
        };
        if conditional {
            cfg_paths.push(value);
        } else {
            *path_attr = Some(value);
        }
        return;
    }
    if !is_ident(attr, 0, "cfg_attr") {
        return;
    }
    if !is_punct(attr, 1, '(') || closing_token(attr, 1) != Some(attr.len() - 1) {
        panic!("unparsed cfg_attr in {}", path.display());
    }
    let inner = &attr[2..attr.len() - 1];
    let mut parts = Vec::new();
    let mut begin = 0;
    let mut depth = 0i32;
    for (i, token) in inner.iter().enumerate() {
        match token.tok {
            Tok::Punct('(' | '[' | '{') => depth += 1,
            Tok::Punct(')' | ']' | '}') => depth -= 1,
            Tok::Punct(',') if depth == 0 => {
                parts.push(&inner[begin..i]);
                begin = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&inner[begin..]);
    for part in parts.into_iter().skip(1).filter(|part| !part.is_empty()) {
        attribute_paths(path, part, true, path_attr, cfg_paths);
    }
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

/// Every file an `include!` names. `include`, `!` and the delimiter are
/// tokens, so `include ! ( .. )` or a comment between them cannot hide a
/// file; that fails `production_sources_from_follows_spaced_include`. A
/// computed path, or anything but one string literal, fails closed.
fn include_children(path: &Path, tokens: &[Token]) -> Vec<PathBuf> {
    let dir = path.parent().expect("a parent directory");
    let mut found = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        if !(is_ident(tokens, i, "include") && is_punct(tokens, i + 1, '!')) {
            continue;
        }
        // `include != x` compares a name; it is not the macro.
        if is_punct(tokens, i + 2, '=') {
            continue;
        }
        let Some(close) = closing_token(tokens, i + 2) else {
            unresolved_include(path, token.line);
        };
        let relative = match &tokens[i + 3..close] {
            [Token {
                tok: Tok::Str(value),
                ..
            }] => value,
            _ => unresolved_include(path, token.line),
        };
        let candidate = dir.join(relative);
        if !candidate.is_file() {
            panic!(
                "missing include {} from {}",
                candidate.display(),
                path.display()
            );
        }
        found.push(candidate);
    }
    found
}

fn unresolved_include(path: &Path, line: usize) -> ! {
    panic!("unresolved include in {}:{line}", path.display())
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
            // A last struct field may omit its comma. Stop at the enclosing
            // `}` and leave that brace in the output, or the next production
            // item is consumed. That fails
            // `test_item_filter_keeps_production_after_comma_less_cfg_test_field`.
            b'}' if parens <= 0 => return i,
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

/// A final `#[cfg(test)]` field may omit its trailing comma. Removing that
/// field must stop at the struct's closing brace and keep the next function.
/// Failing-first: `test_item_filter_keeps_production_after_comma_less_cfg_test_field`.
#[test]
fn test_item_filter_keeps_production_after_comma_less_cfg_test_field() {
    let source = r##"
struct Example {
    live_count: usize,
    #[cfg(test)]
    test_count: usize
}
fn production() { component.start_resident(&handle); }
"##;
    let filtered = without_test_items(source);
    assert!(
        filtered.contains("fn production()"),
        "comma-less test field must not consume the next function:\n{filtered}"
    );
    assert!(filtered.contains("live_count: usize"));
    assert!(!filtered.contains("test_count: usize"));
    assert_eq!(sites("sample.rs", &filtered).len(), 1);
}

#[test]
fn census_source_cannot_supply_its_own_spawn_site() {
    let own = include_str!("start_census_tests.rs");
    assert!(sites("start_census_tests.rs", own).is_empty());
}
