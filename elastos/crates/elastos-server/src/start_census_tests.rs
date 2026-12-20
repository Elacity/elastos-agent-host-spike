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
    let mut code = text.as_bytes().to_vec();
    for token in lex_rust_with_trivia(text) {
        if matches!(
            token.kind,
            LexKind::Comment | LexKind::Str { .. } | LexKind::Char
        ) || is_byte_or_c_string(text, &token)
        {
            for byte in &mut code[token.span.clone()] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
        }
    }
    String::from_utf8(code).expect("mask keeps UTF-8 positions")
}

fn is_byte_or_c_string(text: &str, token: &LexToken) -> bool {
    if token.kind != LexKind::Other {
        return false;
    }
    let span = text.get(token.span.clone()).unwrap_or("");
    span.starts_with("b\"")
        || span.starts_with("c\"")
        || span.starts_with("br")
        || span.starts_with("cr")
}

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

/// One lexed Rust token, with the exact source span it occupies.
#[derive(Clone, Debug)]
pub(super) struct LexToken {
    pub(super) kind: LexKind,
    pub(super) span: std::ops::Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum LexKind {
    Ident { name: String, raw: bool },
    Punct(char),
    Str { value: String },
    Char,
    Comment,
    Other,
}

/// Token trees: a balanced delimiter group, or one leaf.
#[derive(Clone, Debug)]
pub(super) enum TT {
    Group {
        delim: Delim,
        span: std::ops::Range<usize>,
        children: Vec<TT>,
    },
    Ident {
        name: String,
        raw: bool,
        span: std::ops::Range<usize>,
    },
    Punct(char, std::ops::Range<usize>),
    Str {
        value: String,
        span: std::ops::Range<usize>,
    },
    Other(std::ops::Range<usize>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Delim {
    Paren,
    Bracket,
    Brace,
}

impl TT {
    pub(super) fn ident_name(&self) -> Option<&str> {
        match self {
            TT::Ident { name, .. } => Some(name),
            _ => None,
        }
    }

    pub(super) fn is_keyword(&self, kw: &str) -> bool {
        matches!(self, TT::Ident { name, raw: false, .. } if name == kw)
    }

    fn span(&self) -> std::ops::Range<usize> {
        match self {
            TT::Group { span, .. }
            | TT::Ident { span, .. }
            | TT::Punct(_, span)
            | TT::Str { span, .. }
            | TT::Other(span) => span.clone(),
        }
    }
}

fn ident_start(ch: char) -> bool {
    ch == '_' || ch.is_alphabetic()
}

fn ident_continue(ch: char) -> bool {
    ch == '_' || ch.is_alphanumeric()
}

fn next_char(text: &str, at: usize) -> Option<(char, usize)> {
    text[at..].chars().next().map(|ch| (ch, ch.len_utf8()))
}

/// Lex `text` into tokens, dropping comments and whitespace. Unterminated
/// strings and comments consume the rest of the file.
pub(super) fn lex_rust(text: &str) -> Vec<LexToken> {
    lex_rust_with_trivia(text)
        .into_iter()
        .filter(|token| token.kind != LexKind::Comment)
        .collect()
}

fn lex_rust_with_trivia(text: &str) -> Vec<LexToken> {
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let start = i;
        let (ch, len) = next_char(text, i).expect("index inside text");
        if ch.is_whitespace() {
            i += len;
            continue;
        }
        if text[i..].starts_with("//") {
            i += 2;
            while i < text.len() && !text[i..].starts_with('\n') {
                i += next_char(text, i).map(|(_, n)| n).unwrap_or(1);
            }
            tokens.push(LexToken {
                kind: LexKind::Comment,
                span: start..i,
            });
            continue;
        }
        if text[i..].starts_with("/*") {
            i += 2;
            let mut depth = 1usize;
            while i < text.len() && depth > 0 {
                if text[i..].starts_with("/*") {
                    depth += 1;
                    i += 2;
                } else if text[i..].starts_with("*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += next_char(text, i).map(|(_, n)| n).unwrap_or(1);
                }
            }
            tokens.push(LexToken {
                kind: LexKind::Comment,
                span: start..i,
            });
            continue;
        }
        if let Some((kind, end)) = lex_string_like(text, i) {
            tokens.push(LexToken {
                kind,
                span: start..end,
            });
            i = end;
            continue;
        }
        if ch == '\'' || (ch == 'b' && text[i + 1..].starts_with('\'')) {
            if let Some(end) = lex_char_literal(text, i) {
                tokens.push(LexToken {
                    kind: LexKind::Char,
                    span: start..end,
                });
                i = end;
                continue;
            }
            // Lifetime or raw lifetime: `'a` or `'r#async`.
            i += 1;
            if text[i..].starts_with("r#") {
                i += 2;
            }
            while let Some((c, n)) = next_char(text, i) {
                if ident_continue(c) {
                    i += n;
                } else {
                    break;
                }
            }
            tokens.push(LexToken {
                kind: LexKind::Other,
                span: start..i.max(start + 1),
            });
            continue;
        }
        if text[i..].starts_with("r#") {
            let after = i + 2;
            if next_char(text, after).is_some_and(|(c, _)| ident_start(c)) {
                i = after;
                while let Some((c, n)) = next_char(text, i) {
                    if ident_continue(c) {
                        i += n;
                    } else {
                        break;
                    }
                }
                tokens.push(LexToken {
                    kind: LexKind::Ident {
                        name: text[after..i].to_string(),
                        raw: true,
                    },
                    span: start..i,
                });
                continue;
            }
        }
        if ident_start(ch) {
            i += len;
            while let Some((c, n)) = next_char(text, i) {
                if ident_continue(c) {
                    i += n;
                } else {
                    break;
                }
            }
            tokens.push(LexToken {
                kind: LexKind::Ident {
                    name: text[start..i].to_string(),
                    raw: false,
                },
                span: start..i,
            });
            continue;
        }
        if ch.is_ascii_digit() {
            i += len;
            while let Some((c, n)) = next_char(text, i) {
                if c.is_ascii_alphanumeric() || c == '_' || c == '.' {
                    i += n;
                } else {
                    break;
                }
            }
            tokens.push(LexToken {
                kind: LexKind::Other,
                span: start..i,
            });
            continue;
        }
        tokens.push(LexToken {
            kind: LexKind::Punct(ch),
            span: start..start + len,
        });
        i += len;
    }
    tokens
}

fn lex_string_like(text: &str, at: usize) -> Option<(LexKind, usize)> {
    let rest = &text[at..];
    let (prefix, raw) = if rest.starts_with("br") || rest.starts_with("cr") {
        (2, true)
    } else if rest.starts_with('r') {
        (1, true)
    } else if rest.starts_with("b\"") || rest.starts_with("c\"") {
        (1, false)
    } else if rest.starts_with('"') {
        (0, false)
    } else {
        return None;
    };
    let mut j = at + prefix;
    let mut hashes = 0usize;
    if raw {
        while text[j..].starts_with('#') {
            hashes += 1;
            j += 1;
        }
        if !text[j..].starts_with('"') {
            return None;
        }
    }
    if !text[j..].starts_with('"') {
        return None;
    }
    let (value, end) = string_body(text, j + 1, raw, hashes);
    let kind = if rest.starts_with('b') || rest.starts_with('c') {
        LexKind::Other
    } else {
        LexKind::Str { value }
    };
    Some((kind, end))
}

fn string_body(text: &str, from: usize, raw: bool, hashes: usize) -> (String, usize) {
    let mut value = String::new();
    let mut j = from;
    while j < text.len() {
        if text[j..].starts_with('"') && (0..hashes).all(|n| text[j + 1 + n..].starts_with('#')) {
            return (value, j + 1 + hashes);
        }
        if !raw && text[j..].starts_with('\\') {
            let (decoded, next) = decode_escape(text, j);
            value.push_str(&decoded);
            j = next;
            continue;
        }
        let (ch, n) = next_char(text, j).expect("index inside text");
        value.push(ch);
        j += n;
    }
    (value, text.len())
}

fn decode_escape(text: &str, at: usize) -> (String, usize) {
    let after = at + 1;
    let Some((ch, n)) = next_char(text, after) else {
        return (String::new(), text.len());
    };
    match ch {
        'n' => ("\n".to_string(), after + n),
        'r' => ("\r".to_string(), after + n),
        't' => ("\t".to_string(), after + n),
        '0' => ("\0".to_string(), after + n),
        '\\' => ("\\".to_string(), after + n),
        '"' => ("\"".to_string(), after + n),
        '\'' => ("'".to_string(), after + n),
        '\n' => {
            let mut j = after + n;
            while next_char(text, j).is_some_and(|(c, _)| c.is_whitespace()) {
                j += next_char(text, j).unwrap().1;
            }
            (String::new(), j)
        }
        'x' => {
            let hex = text.get(after + n..after + n + 2).unwrap_or("");
            if hex.len() == 2 {
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    return ((byte as char).to_string(), after + n + 2);
                }
            }
            (ch.to_string(), after + n)
        }
        'u' if text[after + n..].starts_with('{') => {
            if let Some(end) = text[after + n + 1..].find('}') {
                let hex = &text[after + n + 1..after + n + 1 + end];
                if let Ok(code) = u32::from_str_radix(hex, 16) {
                    if let Some(decoded) = char::from_u32(code) {
                        return (decoded.to_string(), after + n + 1 + end + 1);
                    }
                }
            }
            (ch.to_string(), after + n)
        }
        other => (other.to_string(), after + n),
    }
}

fn lex_char_literal(text: &str, at: usize) -> Option<usize> {
    let start = if text[at..].starts_with("b'") {
        at + 2
    } else if text[at..].starts_with('\'') {
        at + 1
    } else {
        return None;
    };
    if start >= text.len() {
        return None;
    }
    let mut j = start;
    if text[j..].starts_with('\\') {
        let (_, next) = decode_escape(text, j);
        j = next;
    } else {
        let (ch, n) = next_char(text, j)?;
        if ch == '\'' || ch == '\n' {
            return None;
        }
        j += n;
    }
    if text[j..].starts_with('\'') {
        Some(j + 1)
    } else {
        None
    }
}

/// Parse tokens into a balanced tree. An unmatched delimiter panics.
pub(super) fn parse_token_trees(tokens: &[LexToken]) -> Vec<TT> {
    let mut i = 0;
    let trees = parse_until(tokens, &mut i, None);
    if i != tokens.len() {
        panic!("unmatched delimiter");
    }
    trees
}

fn parse_until(tokens: &[LexToken], i: &mut usize, closer: Option<char>) -> Vec<TT> {
    let mut out = Vec::new();
    while *i < tokens.len() {
        match &tokens[*i].kind {
            LexKind::Punct(c) if Some(*c) == closer => {
                return out;
            }
            LexKind::Punct('(') => out.push(parse_group(tokens, i, Delim::Paren, '(', ')')),
            LexKind::Punct('[') => out.push(parse_group(tokens, i, Delim::Bracket, '[', ']')),
            LexKind::Punct('{') => out.push(parse_group(tokens, i, Delim::Brace, '{', '}')),
            LexKind::Punct(')' | ']' | '}') => panic!("unmatched delimiter"),
            LexKind::Punct(c) => {
                out.push(TT::Punct(*c, tokens[*i].span.clone()));
                *i += 1;
            }
            LexKind::Ident { name, raw } => {
                out.push(TT::Ident {
                    name: name.clone(),
                    raw: *raw,
                    span: tokens[*i].span.clone(),
                });
                *i += 1;
            }
            LexKind::Str { value } => {
                out.push(TT::Str {
                    value: value.clone(),
                    span: tokens[*i].span.clone(),
                });
                *i += 1;
            }
            LexKind::Char | LexKind::Other | LexKind::Comment => {
                out.push(TT::Other(tokens[*i].span.clone()));
                *i += 1;
            }
        }
    }
    if closer.is_some() {
        panic!("unmatched delimiter");
    }
    out
}

fn parse_group(tokens: &[LexToken], i: &mut usize, delim: Delim, open: char, close: char) -> TT {
    let start = tokens[*i].span.start;
    debug_assert!(matches!(tokens[*i].kind, LexKind::Punct(c) if c == open));
    *i += 1;
    let children = parse_until(tokens, i, Some(close));
    if *i >= tokens.len() || !matches!(tokens[*i].kind, LexKind::Punct(c) if c == close) {
        panic!("unmatched delimiter");
    }
    let end = tokens[*i].span.end;
    *i += 1;
    TT::Group {
        delim,
        span: start..end,
        children,
    }
}

pub(super) fn parse_rust(text: &str) -> Vec<TT> {
    parse_token_trees(&lex_rust(text))
}

pub(super) fn decoded_strings(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    collect_strings(&parse_rust(text), &mut out);
    out
}

fn collect_strings(trees: &[TT], out: &mut Vec<String>) {
    for tree in trees {
        match tree {
            TT::Str { value, .. } => out.push(value.clone()),
            TT::Group { children, .. } => collect_strings(children, out),
            _ => {}
        }
    }
}

/// `text` with every item that is compiled only for tests removed.
pub(super) fn without_test_items(text: &str) -> String {
    let mut ranges = test_item_ranges(text);
    ranges.sort_by_key(|range| range.start);
    let mut out = String::new();
    let mut cursor = 0;
    for range in ranges {
        if range.start < cursor {
            continue;
        }
        out.push_str(&text[cursor..range.start]);
        cursor = range.end;
    }
    out.push_str(&text[cursor..]);
    out
}

/// Byte ranges occupied by test-only items, in source order.
pub(super) fn test_item_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let trees = parse_rust(text);
    if inner_cfg_is_test_only(&trees) {
        return std::iter::once(0..text.len()).collect();
    }
    let mut ranges = Vec::new();
    collect_test_ranges(&trees, &mut ranges);
    ranges
}

fn inner_cfg_is_test_only(trees: &[TT]) -> bool {
    let mut i = 0;
    while i < trees.len() {
        if is_pound(trees, i) && punct_is(trees, i + 1, '!') {
            if let Some((cfg, next)) = cfg_attribute(trees, i) {
                if cfg_is_test_only(cfg) {
                    return true;
                }
                i = next;
                continue;
            }
        }
        break;
    }
    false
}

fn collect_test_ranges(trees: &[TT], ranges: &mut Vec<std::ops::Range<usize>>) {
    if inner_cfg_is_test_only(trees) {
        if let (Some(first), Some(last)) = (trees.first(), trees.last()) {
            ranges.push(first.span().start..last.span().end);
        }
        return;
    }
    let mut i = 0;
    while i < trees.len() {
        if let Some((attr_start, cfg, mut next)) = outer_cfg(trees, i) {
            if cfg_is_test_only(cfg) {
                while let Some((_, _, after)) = outer_attribute(trees, next) {
                    next = after;
                }
                let end = consume_test_target(trees, next);
                let start = trees[attr_start].span().start;
                let end_byte = if end == 0 {
                    start
                } else {
                    trees[end - 1].span().end
                };
                ranges.push(start..end_byte);
                i = end;
                continue;
            }
        }
        if let TT::Group {
            children, delim, ..
        } = &trees[i]
        {
            if inner_cfg_is_test_only(children) {
                ranges.push(trees[i].span());
            } else {
                collect_test_ranges(children, ranges);
            }
            let _ = delim;
        }
        i += 1;
    }
}

fn is_pound(trees: &[TT], at: usize) -> bool {
    punct_is(trees, at, '#')
}

fn punct_is(trees: &[TT], at: usize, ch: char) -> bool {
    matches!(trees.get(at), Some(TT::Punct(c, _)) if *c == ch)
}

fn outer_attribute(trees: &[TT], at: usize) -> Option<(usize, &[TT], usize)> {
    if !is_pound(trees, at) {
        return None;
    }
    match trees.get(at + 1) {
        Some(TT::Group {
            delim: Delim::Bracket,
            children,
            ..
        }) => Some((at, children, at + 2)),
        _ => None,
    }
}

fn outer_cfg(trees: &[TT], at: usize) -> Option<(usize, &[TT], usize)> {
    let (start, children, next) = outer_attribute(trees, at)?;
    cfg_contents(children).map(|cfg| (start, cfg, next))
}

fn cfg_attribute(trees: &[TT], at: usize) -> Option<(&[TT], usize)> {
    // Inner: `# ! [ cfg ( ... ) ]`
    if !(is_pound(trees, at) && punct_is(trees, at + 1, '!')) {
        return None;
    }
    match trees.get(at + 2) {
        Some(TT::Group {
            delim: Delim::Bracket,
            children,
            ..
        }) => cfg_contents(children).map(|cfg| (cfg, at + 3)),
        _ => None,
    }
}

fn cfg_contents(attr: &[TT]) -> Option<&[TT]> {
    if attr.first().is_none_or(|t| t.ident_name() != Some("cfg")) {
        return None;
    }
    match attr.get(1) {
        Some(TT::Group {
            delim: Delim::Paren,
            children,
            ..
        }) if attr.len() == 2 => Some(children),
        _ => None,
    }
}

/// True when a `cfg` predicate holds only in a test build.
fn cfg_is_test_only(pred: &[TT]) -> bool {
    let parts = split_cfg_args(pred);
    if parts.is_empty() {
        return false;
    }
    if parts.len() == 1 {
        return cfg_pred_is_test_only(parts[0]);
    }
    false
}

fn cfg_pred_is_test_only(pred: &[TT]) -> bool {
    if pred.len() == 1 && pred[0].is_keyword("test") {
        return true;
    }
    let Some(name) = pred.first().and_then(TT::ident_name) else {
        return false;
    };
    let Some(TT::Group {
        delim: Delim::Paren,
        children,
        ..
    }) = pred.get(1)
    else {
        return false;
    };
    if pred.len() != 2 {
        return false;
    }
    let args = split_cfg_args(children);
    match name {
        "all" => args.iter().any(|arg| cfg_is_test_only(arg)),
        "any" => !args.is_empty() && args.iter().all(|arg| cfg_is_test_only(arg)),
        "not" if args.len() == 1 => {
            let inner = args[0];
            inner.first().is_some_and(|t| t.ident_name() == Some("not"))
                && cfg_pred_is_test_only(match inner.get(1) {
                    Some(TT::Group {
                        delim: Delim::Paren,
                        children,
                        ..
                    }) => children.as_slice(),
                    _ => &[],
                })
        }
        _ => false,
    }
}

fn split_cfg_args(trees: &[TT]) -> Vec<&[TT]> {
    let mut parts = Vec::new();
    let mut begin = 0;
    for (i, tree) in trees.iter().enumerate() {
        if matches!(tree, TT::Punct(',', _)) {
            if begin < i {
                parts.push(&trees[begin..i]);
            }
            begin = i + 1;
        }
    }
    if begin < trees.len() {
        parts.push(&trees[begin..]);
    }
    parts
}

fn consume_test_target(trees: &[TT], from: usize) -> usize {
    let mut i = from;
    while i < trees.len() && is_vis_or_qual(trees, i) {
        if trees[i].is_keyword("pub") {
            i += 1;
            if matches!(
                trees.get(i),
                Some(TT::Group {
                    delim: Delim::Paren,
                    ..
                })
            ) {
                i += 1;
            }
            continue;
        }
        i += 1;
    }
    if i >= trees.len() {
        return trees.len();
    }
    if trees[i].is_keyword("let") {
        return consume_to_semi(trees, i);
    }
    if trees[i].is_keyword("if") {
        return consume_if(trees, i);
    }
    if is_semi_item(trees, i) {
        return consume_to_semi(trees, i);
    }
    if is_block_item(trees, i) {
        return consume_block_item(trees, i);
    }
    if let Some(end) = consume_macro_invocation(trees, i) {
        return end;
    }
    if matches!(
        trees.get(i),
        Some(TT::Group {
            delim: Delim::Brace,
            ..
        })
    ) {
        let mut end = i + 1;
        if punct_is(trees, end, ';') {
            end += 1;
        }
        return end;
    }
    consume_until_comma_semi_or_bar(trees, i)
}

/// `#[cfg(test)] thread_local! { ... }` and `#[cfg(test)] assert!(...)` are
/// macro items. The bang and the following delimiter group belong to the
/// test-only item. Leaving the brace for the fail-closed path panics on
/// real production files that keep those test hooks.
fn consume_macro_invocation(trees: &[TT], from: usize) -> Option<usize> {
    let mut i = from;
    trees.get(i).and_then(TT::ident_name)?;
    i += 1;
    while punct_is(trees, i, ':') && punct_is(trees, i + 1, ':') {
        i += 2;
        trees.get(i).and_then(TT::ident_name)?;
        i += 1;
    }
    if !punct_is(trees, i, '!') {
        return None;
    }
    i += 1;
    match trees.get(i) {
        Some(TT::Group { .. }) => {
            i += 1;
            if punct_is(trees, i, ';') {
                i += 1;
            }
            Some(i)
        }
        _ => None,
    }
}

fn is_vis_or_qual(trees: &[TT], at: usize) -> bool {
    trees[at].is_keyword("pub")
        || trees[at].is_keyword("unsafe")
        || trees[at].is_keyword("async")
        || trees[at].is_keyword("const")
        || trees[at].is_keyword("default")
        || trees[at].is_keyword("extern")
}

fn is_semi_item(trees: &[TT], at: usize) -> bool {
    trees[at].is_keyword("const")
        || trees[at].is_keyword("static")
        || trees[at].is_keyword("type")
        || trees[at].is_keyword("use")
        || (trees[at].is_keyword("extern")
            && (trees.get(at + 1).is_some_and(|t| t.is_keyword("crate"))
                || matches!(trees.get(at + 1), Some(TT::Str { .. }))))
}

fn is_block_item(trees: &[TT], at: usize) -> bool {
    [
        "mod",
        "fn",
        "struct",
        "enum",
        "union",
        "trait",
        "impl",
        "unsafe",
        "async",
        "pub",
        "extern",
        "macro_rules",
        "match",
        "loop",
        "while",
        "for",
        "if",
    ]
    .iter()
    .any(|kw| trees[at].is_keyword(kw))
}

fn consume_to_semi(trees: &[TT], from: usize) -> usize {
    let mut i = from;
    while i < trees.len() {
        if punct_is(trees, i, ';') {
            return i + 1;
        }
        i += 1;
    }
    trees.len()
}

fn consume_block_item(trees: &[TT], from: usize) -> usize {
    let mut i = from;
    while i < trees.len() {
        if punct_is(trees, i, ';') {
            return i + 1;
        }
        if matches!(
            trees.get(i),
            Some(TT::Group {
                delim: Delim::Brace,
                ..
            })
        ) {
            return i + 1;
        }
        i += 1;
    }
    trees.len()
}

fn consume_if(trees: &[TT], from: usize) -> usize {
    let mut i = consume_block_item(trees, from);
    while trees.get(i).is_some_and(|t| t.is_keyword("else")) {
        i += 1;
        i = consume_block_item(trees, i);
    }
    i
}

fn consume_until_comma_semi_or_bar(trees: &[TT], from: usize) -> usize {
    let mut i = from;
    while i < trees.len() {
        if punct_is(trees, i, ',') || punct_is(trees, i, ';') {
            return i + 1;
        }
        if punct_is(trees, i, '|') {
            return i;
        }
        if matches!(
            trees.get(i),
            Some(TT::Group {
                delim: Delim::Brace,
                ..
            })
        ) && !preceded_by_fat_arrow(trees, i)
            && !brace_belongs_to_item(trees, i)
        {
            panic!("unexpected block in test-only item");
        }
        i += 1;
    }
    trees.len()
}

fn preceded_by_fat_arrow(trees: &[TT], at: usize) -> bool {
    at >= 2 && punct_is(trees, at - 2, '=') && punct_is(trees, at - 1, '>')
}

/// A `{` after a name, `>`, or `)` is the body of an enum variant, struct
/// literal, or pattern (`Tokio { ... }`, `Self::Tokio { ... }`). It belongs
/// to the current test-only item. A `{` after any other token would be the
/// next production block and still fails closed.
fn brace_belongs_to_item(trees: &[TT], at: usize) -> bool {
    if at == 0 {
        return false;
    }
    trees[at - 1].ident_name().is_some()
        || punct_is(trees, at - 1, '>')
        || matches!(
            trees.get(at - 1),
            Some(TT::Group {
                delim: Delim::Paren | Delim::Bracket,
                ..
            })
        )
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
    let trees = parse_rust(text);
    refuse_macro_include_or_mod(path, &trees);
    let mut found = module_children(path, kind, &trees);
    found.extend(
        include_children(path, &trees)
            .into_iter()
            .map(|file| (file, ModDir::Either)),
    );
    found
}

fn refuse_macro_include_or_mod(path: &Path, trees: &[TT]) {
    refuse_macro_include_or_mod_in(path, trees, &include_aliases(trees));
}

fn refuse_macro_include_or_mod_in(path: &Path, trees: &[TT], aliases: &BTreeSet<String>) {
    let mut i = 0;
    while i < trees.len() {
        if trees[i].is_keyword("macro_rules") {
            if let Some(TT::Group { children, .. }) = trees.get(i + 2).or_else(|| trees.get(i + 1))
            {
                if macro_body_has_mod_or_include(children, aliases) {
                    unparsed_module(path, 0);
                }
            }
        }
        if let TT::Group { children, .. } = &trees[i] {
            refuse_macro_include_or_mod_in(path, children, aliases);
        }
        i += 1;
    }
}

fn macro_body_has_mod_or_include(trees: &[TT], aliases: &BTreeSet<String>) -> bool {
    for (i, tree) in trees.iter().enumerate() {
        if tree.is_keyword("mod") {
            return true;
        }
        if tree.ident_name() == Some("include") && punct_is(trees, i + 1, '!') {
            return true;
        }
        if tree
            .ident_name()
            .is_some_and(|name| aliases.contains(name) && punct_is(trees, i + 1, '!'))
        {
            return true;
        }
        if let TT::Group { children, .. } = tree {
            if macro_body_has_mod_or_include(children, aliases) {
                return true;
            }
        }
    }
    false
}

/// Every file module the tokens declare. The `mod` keyword is a token, so an
/// attribute or another item on the same line, a line break or a comment
/// cannot hide a file. A file module inside an inline module resolves under
/// that module's folder, and `#[cfg_attr(.., path)]` alternatives are all
/// read. A `mod` this walk cannot read panics. Going back to the line walk
/// fails `production_sources_from_follows_every_mod_form`.
fn module_children(path: &Path, kind: ModDir, trees: &[TT]) -> Vec<(PathBuf, ModDir)> {
    let mut found = Vec::new();
    module_children_in(path, kind, trees, &[], &mut found);
    found
}

fn module_children_in(
    path: &Path,
    kind: ModDir,
    trees: &[TT],
    inline: &[String],
    found: &mut Vec<(PathBuf, ModDir)>,
) {
    let mut i = 0;
    while i < trees.len() {
        if trees[i].is_keyword("mod") {
            let name = match trees.get(i + 1).and_then(TT::ident_name) {
                Some(name) => name.to_string(),
                None => unparsed_module(path, 0),
            };
            let (path_attr, cfg_paths) = module_path_attributes(path, trees, i);
            if matches!(
                trees.get(i + 2),
                Some(TT::Group {
                    delim: Delim::Brace,
                    ..
                })
            ) && path_attr.is_none()
                && cfg_paths.is_empty()
            {
                if let Some(TT::Group { children, .. }) = trees.get(i + 2) {
                    let mut nested = inline.to_vec();
                    nested.push(name);
                    module_children_in(path, kind, children, &nested, found);
                }
                // The brace group belongs to this inline module. Walking it
                // again with an empty inline prefix would resolve `mod inner`
                // beside the parent file.
                i += 2;
            } else if punct_is(trees, i + 2, ';') {
                let inline_refs: Vec<&str> = inline.iter().map(String::as_str).collect();
                found.extend(resolve_module_files(
                    path,
                    kind,
                    &inline_refs,
                    &name,
                    path_attr.as_deref(),
                    &cfg_paths,
                ));
            } else {
                unparsed_module(path, 0);
            }
        } else if let TT::Group {
            children,
            delim: Delim::Brace,
            ..
        } = &trees[i]
        {
            module_children_in(path, kind, children, inline, found);
        }
        i += 1;
    }
}

fn unparsed_module(path: &Path, line: usize) -> ! {
    panic!("unparsed module declaration at {}:{line}", path.display())
}

/// The `#[path]` value and every `#[cfg_attr(.., path = ..)]` value on the
/// item whose `mod` keyword is token `mod_at`. Visibility and every outer
/// attribute before the keyword are read as tokens.
fn module_path_attributes(
    path: &Path,
    trees: &[TT],
    mod_at: usize,
) -> (Option<String>, Vec<String>) {
    let mut end = mod_at;
    if end > 0 && trees[end - 1].is_keyword("pub") {
        end -= 1;
    } else if end >= 2
        && matches!(
            trees.get(end - 1),
            Some(TT::Group {
                delim: Delim::Paren,
                ..
            })
        )
        && trees[end - 2].is_keyword("pub")
    {
        end -= 2;
    }
    let mut path_attr = None;
    let mut cfg_paths = Vec::new();
    while end >= 2 {
        match (&trees[end - 2], &trees[end - 1]) {
            (
                TT::Punct('#', _),
                TT::Group {
                    delim: Delim::Bracket,
                    children,
                    ..
                },
            ) => {
                attribute_paths(path, children, false, &mut path_attr, &mut cfg_paths);
                end -= 2;
            }
            _ => break,
        }
    }
    (path_attr, cfg_paths)
}

/// Record a `path = ".."` attribute, or each one inside `cfg_attr`.
fn attribute_paths(
    path: &Path,
    attr: &[TT],
    conditional: bool,
    path_attr: &mut Option<String>,
    cfg_paths: &mut Vec<String>,
) {
    if attr.first().and_then(TT::ident_name) == Some("path") {
        let value = match (attr.get(1), attr.get(2)) {
            (Some(TT::Punct('=', _)), Some(TT::Str { value, .. })) if attr.len() == 3 => {
                value.clone()
            }
            _ => panic!("unresolved module path attribute in {}", path.display()),
        };
        if conditional {
            cfg_paths.push(value);
        } else {
            *path_attr = Some(value);
        }
        return;
    }
    if attr.first().and_then(TT::ident_name) != Some("cfg_attr") {
        return;
    }
    let Some(TT::Group {
        delim: Delim::Paren,
        children,
        ..
    }) = attr.get(1)
    else {
        panic!("unparsed cfg_attr in {}", path.display());
    };
    if attr.len() != 2 {
        panic!("unparsed cfg_attr in {}", path.display());
    }
    let parts = split_cfg_args(children);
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

fn include_aliases(trees: &[TT]) -> BTreeSet<String> {
    let mut aliases = BTreeSet::new();
    for item in use_items_from_trees(trees) {
        if matches!(
            item.path.as_str(),
            "include" | "std::include" | "core::include"
        ) {
            if let Some(binding) = item.binding {
                aliases.insert(binding);
            }
        }
    }
    aliases
}

struct UseItemLite {
    path: String,
    binding: Option<String>,
}

fn use_items_from_trees(trees: &[TT]) -> Vec<UseItemLite> {
    let mut out = Vec::new();
    collect_use_items(trees, &mut out);
    out
}

fn collect_use_items(trees: &[TT], out: &mut Vec<UseItemLite>) {
    let mut i = 0;
    while i < trees.len() {
        if trees[i].is_keyword("use") {
            let _ = parse_use_tree_tt(trees, i + 1, "", out);
        }
        if let TT::Group { children, .. } = &trees[i] {
            collect_use_items(children, out);
        }
        i += 1;
    }
}

/// Walk one `use` tree, including grouped forms such as
/// `use std::{include as pull}`. A grouped alias that this walk misses
/// would hide `pull!("hidden.rs")` from the include walker.
fn parse_use_tree_tt(
    trees: &[TT],
    mut i: usize,
    prefix: &str,
    out: &mut Vec<UseItemLite>,
) -> Option<usize> {
    if punct_is(trees, i, ':') && punct_is(trees, i + 1, ':') {
        i += 2;
    }
    if let Some(TT::Group {
        delim: Delim::Brace,
        children,
        ..
    }) = trees.get(i)
    {
        let mut j = 0;
        while j < children.len() {
            if matches!(children[j], TT::Punct(',', _)) {
                j += 1;
                continue;
            }
            j = parse_use_tree_tt(children, j, prefix, out)?;
        }
        return Some(i + 1);
    }
    if punct_is(trees, i, '*') {
        return Some(i + 1);
    }
    let mut path: Vec<String> = if prefix.is_empty() {
        Vec::new()
    } else {
        prefix.split("::").map(str::to_string).collect()
    };
    loop {
        let name = trees.get(i)?.ident_name()?;
        if name != "self" || path.is_empty() {
            path.push(name.to_string());
        }
        i += 1;
        if punct_is(trees, i, ':') && punct_is(trees, i + 1, ':') {
            i += 2;
            if matches!(
                trees.get(i),
                Some(TT::Group {
                    delim: Delim::Brace,
                    ..
                })
            ) || punct_is(trees, i, '*')
            {
                return parse_use_tree_tt(trees, i, &path.join("::"), out);
            }
            continue;
        }
        if matches!(
            trees.get(i),
            Some(TT::Group {
                delim: Delim::Brace,
                ..
            })
        ) {
            return parse_use_tree_tt(trees, i, &path.join("::"), out);
        }
        let mut binding = path.last().cloned();
        if trees.get(i).is_some_and(|t| t.is_keyword("as")) {
            binding = trees
                .get(i + 1)
                .and_then(TT::ident_name)
                .and_then(|alias| (alias != "_").then(|| alias.to_string()));
            i += 2;
        }
        out.push(UseItemLite {
            path: path.join("::"),
            binding,
        });
        return Some(i);
    }
}

/// Every file an `include!` names. `include`, `!` and the delimiter are
/// tokens, so `include ! ( .. )` or a comment between them cannot hide a
/// file; that fails `production_sources_from_follows_spaced_include`. A
/// computed path, or anything but one string literal, fails closed.
fn include_children(path: &Path, trees: &[TT]) -> Vec<PathBuf> {
    let dir = path.parent().expect("a parent directory");
    let aliases = include_aliases(trees);
    let mut found = Vec::new();
    include_children_in(path, dir, trees, &aliases, &mut found);
    found
}

fn include_children_in(
    path: &Path,
    dir: &Path,
    trees: &[TT],
    aliases: &BTreeSet<String>,
    found: &mut Vec<PathBuf>,
) {
    let mut i = 0;
    while i < trees.len() {
        let is_include = trees[i].ident_name() == Some("include")
            || trees[i]
                .ident_name()
                .is_some_and(|name| aliases.contains(name));
        let qualified = (trees[i].ident_name() == Some("std")
            || trees[i].ident_name() == Some("core"))
            && punct_is(trees, i + 1, ':')
            && punct_is(trees, i + 2, ':')
            && trees.get(i + 3).and_then(TT::ident_name) == Some("include");
        let bang_at = if qualified {
            i + 4
        } else if is_include {
            i + 1
        } else {
            i
        };
        if (is_include || qualified) && punct_is(trees, bang_at, '!') {
            if punct_is(trees, bang_at + 1, '=') {
                i += 1;
                continue;
            }
            let group = trees.get(bang_at + 1);
            let relative = match group {
                Some(TT::Group { children, .. }) => match children.as_slice() {
                    [TT::Str { value, .. }] => value.clone(),
                    _ => unresolved_include(path, 0),
                },
                _ => unresolved_include(path, 0),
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
        }
        if let TT::Group { children, .. } = &trees[i] {
            include_children_in(path, dir, children, aliases, found);
        }
        i += 1;
    }
}

fn unresolved_include(path: &Path, line: usize) -> ! {
    panic!("unresolved include in {}:{line}", path.display())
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

/// Failing-first: `test_item_filter_keeps_production_after_comma_less_cfg_test_param`.
#[test]
fn test_item_filter_keeps_production_after_comma_less_cfg_test_param() {
    let source = "fn prod(a: u8, #[cfg(test)] b: u8) { component.start_resident(&handle); }\n";
    let filtered = without_test_items(source);
    assert!(
        filtered.contains("component.start_resident"),
        "comma-less test parameter must keep the production body:\n{filtered}"
    );
}

/// Failing-first: `test_item_filter_keeps_production_after_comma_less_cfg_test_arg_and_tuple`.
#[test]
fn test_item_filter_keeps_production_after_comma_less_cfg_test_arg_and_tuple() {
    let call = "fn prod() { if check(1, #[cfg(test)] 2) { component.start_resident(&handle); } }\n";
    let tuple =
        "fn prod() { match (1, #[cfg(test)] 2) { _ => component.start_resident(&handle) } }\n";
    for source in [call, tuple] {
        let filtered = without_test_items(source);
        assert!(
            filtered.contains("component.start_resident"),
            "comma-less test argument must keep the production block:\n{filtered}"
        );
    }
}

/// Failing-first: `test_item_filter_keeps_production_after_comma_less_cfg_test_array`.
#[test]
fn test_item_filter_keeps_production_after_comma_less_cfg_test_array() {
    let source = "fn prod(x: [u8; 2]) { if x == [1, #[cfg(test)] 2] { component.start_resident(&handle); } }\n";
    let filtered = without_test_items(source);
    assert!(
        filtered.contains("component.start_resident"),
        "comma-less test array element must keep the production body:\n{filtered}"
    );
}

/// Failing-first: `test_item_filter_keeps_production_after_comma_less_cfg_test_closure_param`.
#[test]
fn test_item_filter_keeps_production_after_comma_less_cfg_test_closure_param() {
    let source = "fn prod() { let _ = |a: i32, #[cfg(test)] b: i32| { component.start_resident(&handle); }; }\n";
    let filtered = without_test_items(source);
    assert!(
        filtered.contains("component.start_resident"),
        "comma-less test closure parameter must keep the production body:\n{filtered}"
    );
}

/// Failing-first: `test_item_filter_strips_cfg_test_if_else_and_inner_cfg`.
#[test]
fn test_item_filter_strips_cfg_test_if_else_and_inner_cfg() {
    let if_else = "fn prod(c: bool) { #[cfg(test)] if c { hidden(); } else { component.start_resident(&handle); } }\n";
    let filtered = without_test_items(if_else);
    assert!(
        !filtered.contains("component.start_resident") && !filtered.contains("hidden()"),
        "cfg(test) if/else must be stripped:\n{filtered}"
    );
    let inner = "#![cfg(test)]\nfn t() { component.start_resident(&handle); }\n";
    let filtered = without_test_items(inner);
    assert!(
        !filtered.contains("component.start_resident"),
        "inner cfg(test) must drop the file:\n{filtered}"
    );
}

/// Failing-first: `test_item_filter_strips_spaced_and_nested_cfg_test`.
#[test]
fn test_item_filter_strips_spaced_and_nested_cfg_test() {
    for attr in [
        "# [ cfg ( test ) ]",
        "#[cfg( test )]",
        "#[r#cfg(test)]",
        "#[cfg(all(unix, all(test, feature = \"x\")))]",
        "#[cfg(any(test, all(test, unix)))]",
        "#[cfg(not(not(test)))]",
    ] {
        let source = format!("{attr}\nmod hidden {{ fn t() {{ component.start_resident(&handle); }} }}\nfn production() {{}}\n");
        let filtered = without_test_items(&source);
        assert!(
            !filtered.contains("component.start_resident"),
            "{attr} must strip the test module:\n{filtered}"
        );
        assert!(filtered.contains("fn production()"), "{filtered}");
    }
    for attr in ["#[cfg(any(test, unix))]", "#[cfg(not(test))]"] {
        let source = format!("{attr}\nfn kept() {{ component.start_resident(&handle); }}\n");
        let filtered = without_test_items(&source);
        assert!(
            filtered.contains("component.start_resident"),
            "{attr} must keep production code:\n{filtered}"
        );
    }
}

/// Failing-first: `code_only_masks_unicode_char_and_c_string_literals`.
#[test]
fn code_only_masks_unicode_char_and_c_string_literals() {
    let source = "fn prod() { let _ = ('\\x22', '\\u{7b}', 'é', b'\\'', 'r#async); let _ = c\"{\"; let _ = cr#\"{\"#; component.start_resident(&handle); }\n";
    let masked = code_only(source);
    assert_eq!(
        masked.matches('{').count(),
        1,
        "char and C-string braces must be masked:\n{masked}"
    );
    assert_eq!(
        masked.matches('}').count(),
        1,
        "char and C-string braces must be masked:\n{masked}"
    );
    let filtered = without_test_items(source);
    assert!(filtered.contains("component.start_resident"), "{filtered}");
}

/// Failing-first: `test_item_filter_strips_cfg_test_enum_variant_body`.
#[test]
fn test_item_filter_strips_cfg_test_enum_variant_body() {
    let source = "enum Clock {\n    System,\n    #[cfg(test)]\n    Tokio { at: u8 }\n}\nfn production(a: u8, #[cfg(test)] b: u8) { component.start_resident(&handle); }\n";
    let filtered = without_test_items(source);
    assert!(
        !filtered.contains("Tokio"),
        "cfg(test) enum variant must be stripped:\n{filtered}"
    );
    assert!(
        filtered.contains("component.start_resident"),
        "comma-less cfg(test) variant must keep the following production function:\n{filtered}"
    );
}

/// Failing-first: `test_item_filter_strips_cfg_test_macro_invocation`.
#[test]
fn test_item_filter_strips_cfg_test_macro_invocation() {
    let source = "#[cfg(test)]\nthread_local! { static X: u8 = 1; }\nfn production() { if check(1, #[cfg(test)] 2) { component.start_resident(&handle); } }\n";
    let filtered = without_test_items(source);
    assert!(
        !filtered.contains("thread_local"),
        "cfg(test) macro invocation must be stripped:\n{filtered}"
    );
    assert!(
        filtered.contains("component.start_resident"),
        "comma-less cfg(test) macro argument must keep the production block:\n{filtered}"
    );
}

/// Failing-first: `production_sources_from_panics_on_unmatched_delimiter`.
#[test]
#[should_panic(expected = "unmatched delimiter")]
fn production_sources_from_panics_on_unmatched_delimiter() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    std::fs::write(&root, "fn prod() {\n").expect("write lib.rs");
    let _ = production_sources_from(dir.path(), vec![root]);
}
