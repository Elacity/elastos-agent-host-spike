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

#[path = "start_census_syn.rs"]
mod syn_census;
pub(super) mod vm_host_tools;
/// One name a `use` tree brings in.
pub(super) struct CensusUseItem {
    pub(super) path: String,
    pub(super) binding: Option<String>,
    pub(super) glob: bool,
}

pub(super) use syn_census::{
    collect_file_scope_and_data, in_memory_file_links, inferred_mod_path, parse_census_file,
    CensusBindings, FileScanData, ModPath, ResolvedScopeGraph, ScopeGraph,
};

pub(super) fn census_use_items(text: &str) -> Vec<CensusUseItem> {
    syn_census::census_use_items(text)
}

pub(super) fn census_extern_crates(text: &str) -> Vec<(String, String)> {
    syn_census::census_extern_crates(text)
}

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
/// Valid Rust uses `proc_macro2`'s tokenizer (`syn_census::code_only_tokens`);
/// only synthetic mutation tests with unbalanced delimiters fall back to
/// comment/literal masking.
pub(super) fn code_only(text: &str) -> String {
    syn_census::code_only_tokens(text).unwrap_or_else(|| mask_comments_and_strings_unbalanced(text))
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

/// Production sources reachable via `mod` and `include!` from one compiling
/// crate's `roots`, keyed relative to `base` (with `/` separators), with every
/// `#[cfg(test)]` item removed before child declarations are resolved.
pub(super) fn production_sources_from(
    base: &Path,
    roots: Vec<PathBuf>,
) -> BTreeMap<String, String> {
    walk_crate_sources(base, &roots, true)
}

/// Production sources across multiple compiling crates, walking each crate's
/// roots with its own isolated include-alias map so an include alias in one
/// crate cannot rewrite an unrelated macro in another. Deleting this per-crate
/// isolation fails `census_keeps_include_aliases_isolated_per_crate`.
pub(super) fn production_sources_from_crates(
    base: &Path,
    crate_roots: &[Vec<PathBuf>],
) -> BTreeMap<String, String> {
    walk_crates_sources(base, crate_roots, true)
}

/// Every source reachable from one compiling crate's `roots` when test items
/// are kept: the production files plus those only a `#[cfg(test)]` item
/// declares. The census completeness check uses it to tell a test-only file
/// from a file the walk missed.
pub(super) fn declared_sources_from(base: &Path, roots: Vec<PathBuf>) -> BTreeMap<String, String> {
    walk_crate_sources(base, &roots, false)
}

/// Every source reachable across multiple compiling crates when test items are
/// kept, with include-alias resolution isolated per crate.
pub(super) fn declared_sources_from_crates(
    base: &Path,
    crate_roots: &[Vec<PathBuf>],
) -> BTreeMap<String, String> {
    walk_crates_sources(base, crate_roots, false)
}

fn walk_crates_sources(
    base: &Path,
    crate_roots: &[Vec<PathBuf>],
    strip_tests: bool,
) -> BTreeMap<String, String> {
    let mut sources = BTreeMap::new();
    for roots in crate_roots {
        sources.extend(walk_crate_sources(base, roots, strip_tests));
    }
    sources
}

/// Nearest enclosing `Cargo.toml` directory under `base` for a canonical root
/// path. Used to fail closed when roots from multiple Cargo crates are passed
/// to the single-crate walker.
fn nearest_crate_manifest(base: &Path, path: &Path) -> Option<PathBuf> {
    let mut dir = path.parent();
    while let Some(current) = dir {
        if !current.starts_with(base) {
            break;
        }
        if current.join("Cargo.toml").is_file() {
            return Some(current.to_path_buf());
        }
        if current == base {
            break;
        }
        dir = current.parent();
    }
    None
}

fn read_crate_manifest(crate_dir: &Path) -> toml::Value {
    let path = crate_dir.join("Cargo.toml");
    let text =
        fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    toml::from_str(&text).unwrap_or_else(|err| panic!("parse {}: {err}", path.display()))
}

fn package_flag(manifest: &toml::Value, key: &str, default: bool) -> bool {
    manifest
        .get("package")
        .and_then(|package| package.get(key))
        .and_then(toml::Value::as_bool)
        .unwrap_or(default)
}

fn push_existing_root(roots: &mut BTreeSet<PathBuf>, path: PathBuf) {
    if path.is_file() {
        roots.insert(path);
    }
}

fn push_required_root(roots: &mut BTreeSet<PathBuf>, path: PathBuf) {
    if !path.is_file() {
        panic!("missing {}", path.display());
    }
    roots.insert(path);
}

fn default_bin_path(crate_dir: &Path, name: &str) -> PathBuf {
    let named = crate_dir.join("src/bin").join(format!("{name}.rs"));
    if named.is_file() {
        return named;
    }
    let nested = crate_dir.join("src/bin").join(name).join("main.rs");
    if nested.is_file() {
        return nested;
    }
    let package_main = crate_dir.join("src/main.rs");
    if package_main.is_file() {
        return package_main;
    }
    named
}

fn collect_auto_bins(crate_dir: &Path, roots: &mut BTreeSet<PathBuf>) {
    push_existing_root(roots, crate_dir.join("src/main.rs"));
    let bin_dir = crate_dir.join("src/bin");
    if !bin_dir.is_dir() {
        return;
    }
    let entries =
        fs::read_dir(&bin_dir).unwrap_or_else(|err| panic!("read {}: {err}", bin_dir.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|err| panic!("read {} entry: {err}", bin_dir.display()));
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            roots.insert(path);
        } else if path.is_dir() {
            push_existing_root(roots, path.join("main.rs"));
        }
    }
}

fn discover_crate_production_roots(crate_dir: &Path) -> BTreeSet<PathBuf> {
    let manifest = read_crate_manifest(crate_dir);
    let mut roots = BTreeSet::new();
    if let Some(lib) = manifest.get("lib") {
        if let Some(path) = lib.get("path").and_then(toml::Value::as_str) {
            push_required_root(&mut roots, crate_dir.join(path));
        } else {
            // Cargo uses src/lib.rs when [lib] omits path, even if autolib is false.
            push_required_root(&mut roots, crate_dir.join("src/lib.rs"));
        }
    } else if package_flag(&manifest, "autolib", true) {
        push_existing_root(&mut roots, crate_dir.join("src/lib.rs"));
    }
    if let Some(bins) = manifest.get("bin").and_then(toml::Value::as_array) {
        for bin in bins {
            if let Some(path) = bin.get("path").and_then(toml::Value::as_str) {
                push_required_root(&mut roots, crate_dir.join(path));
            } else if let Some(name) = bin.get("name").and_then(toml::Value::as_str) {
                push_required_root(&mut roots, default_bin_path(crate_dir, name));
            }
        }
    }
    if package_flag(&manifest, "autobins", true) {
        collect_auto_bins(crate_dir, &mut roots);
    }
    roots
}

/// Library, binary, `src/bin`, and explicit Cargo target roots for one crate.
pub(super) fn crate_production_roots(crate_dir: &Path) -> Vec<PathBuf> {
    let roots = discover_crate_production_roots(crate_dir);
    if roots.is_empty() {
        panic!("no production roots in {}", crate_dir.display());
    }
    roots.into_iter().collect()
}

/// Production target roots for one Cargo package, each in its own singleton
/// walker group so Rust compiles and walks every target with isolated aliases.
pub(super) fn crate_target_roots(crate_dir: &Path) -> Vec<Vec<PathBuf>> {
    crate_production_roots(crate_dir)
        .into_iter()
        .map(|root| vec![root])
        .collect()
}

fn is_standalone_target_path(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|name| name.to_str()),
        Some("lib.rs" | "main.rs")
    ) || path
        .parent()
        .and_then(|parent| parent.file_name())
        .and_then(|name| name.to_str())
        == Some("bin")
}

/// Walked production target sources together with their exact Rust module-,
/// visibility-, and block-scoped alias graph and collected file paths.
pub(super) struct WalkedTarget {
    pub(super) sources: BTreeMap<String, String>,
    pub(super) graph: ScopeGraph,
    pub(super) file_scans: BTreeMap<String, Vec<FileScanData>>,
}

/// Walk one compiling target's production roots and retain its scoped alias
/// graph (including explicit `#[path]` module bindings and spliced `include!`
/// scopes) so networking tripwire scans preserve exact Rust module scope.
pub(super) fn walk_production_target(base: &Path, roots: &[PathBuf]) -> WalkedTarget {
    walk_crate_sources_detailed(base, roots, true)
        .expect("production target walk returns WalkedTarget")
}

fn walk_crate_sources(
    base: &Path,
    roots: &[PathBuf],
    strip_tests: bool,
) -> BTreeMap<String, String> {
    match walk_crate_sources_detailed(base, roots, strip_tests) {
        Ok(target) => target.sources,
        Err(declared) => declared,
    }
}

fn walk_crate_sources_detailed(
    base: &Path,
    roots: &[PathBuf],
    strip_tests: bool,
) -> Result<WalkedTarget, BTreeMap<String, String>> {
    let base = fs::canonicalize(base).unwrap_or_else(|_| panic!("missing {}", base.display()));
    // Reject mixed-crate and multi-target root lists in the single-target
    // walker so include aliases stay scoped to one Rust compilation target.
    // Deleting these guards fails
    // `census_keeps_include_aliases_isolated_per_crate` and
    // `census_keeps_aliases_isolated_across_same_package_targets`.
    let mut crate_manifest: Option<Option<PathBuf>> = None;
    let mut distinct_roots: BTreeSet<PathBuf> = BTreeSet::new();
    let mut parsed_roots: Vec<(PathBuf, PathBuf, ModDir)> = Vec::new();
    for root in roots {
        let canonical =
            fs::canonicalize(root).unwrap_or_else(|_| panic!("missing {}", root.display()));
        distinct_roots.insert(canonical.clone());
        let manifest = nearest_crate_manifest(&base, &canonical);
        if let Some(expected) = &crate_manifest {
            if expected != &manifest {
                panic!(
                    "single-target census walk received roots from multiple crates: {:?} and {:?}",
                    expected, manifest
                );
            }
        } else {
            crate_manifest = Some(manifest);
        }
        let beside = matches!(
            root.file_name().and_then(|name| name.to_str()),
            Some("lib.rs" | "main.rs" | "mod.rs")
        );
        parsed_roots.push((
            root.clone(),
            canonical,
            if beside {
                ModDir::Beside
            } else {
                ModDir::Either
            },
        ));
    }
    let mut target_roots: BTreeSet<PathBuf> = BTreeSet::new();
    if let Some(Some(manifest_dir)) = &crate_manifest {
        for target in discover_crate_production_roots(manifest_dir) {
            if let Ok(canon) = fs::canonicalize(&target) {
                target_roots.insert(canon);
            }
        }
    }
    if distinct_roots.len() > 1 {
        let has_target_root = distinct_roots
            .iter()
            .any(|canon| target_roots.contains(canon) || is_standalone_target_path(canon))
            || roots.iter().any(|root| is_standalone_target_path(root));
        if has_target_root {
            panic!(
                "single-target census walk received roots from multiple crates/targets: {:?}",
                distinct_roots
            );
        }
    }

    // Queue entries: (file path, module dir mode, explicit ScopeId for `include!`, ModPath).
    let mut queue: Vec<(PathBuf, ModDir, Option<usize>, ModPath)> = parsed_roots
        .into_iter()
        .map(|(root, canon, kind)| {
            let is_target_root = target_roots.contains(&canon)
                || is_standalone_target_path(&canon)
                || is_standalone_target_path(&root);
            let mod_path = if is_target_root {
                Vec::new()
            } else {
                canon
                    .strip_prefix(&base)
                    .ok()
                    .map(|rel| inferred_mod_path(&rel.to_string_lossy()))
                    .unwrap_or_default()
            };
            (root, kind, None, mod_path)
        })
        .collect();

    // Phase 1: walk production sources with `#[cfg(test)]` stripped so
    // test-only include aliases can never leak into production macro calls,
    // even during the declared-source walk. Deleting this phase separation
    // fails `census_excludes_test_only_generics_and_verbatim_items`.
    let mut prod_sources = BTreeMap::new();
    let mut prod_raw_mounts: Vec<(String, PathBuf, ModDir, ModPath, String)> = Vec::new();
    let mut prod_mounts: Vec<(String, PathBuf, FileScanData)> = Vec::new();
    let mut visited_mounts: BTreeSet<(PathBuf, usize)> = BTreeSet::new();
    let mut visited_paths = BTreeSet::new();
    let mut prod_graph = ScopeGraph::new(&CensusBindings::new());
    let mut last_include_graph: Option<ResolvedScopeGraph> = None;
    let mut checked_mounts = BTreeSet::new();
    loop {
        while let Some((path, kind, explicit_scope, mod_path)) = queue.pop() {
            let path =
                fs::canonicalize(&path).unwrap_or_else(|_| panic!("missing {}", path.display()));
            let Ok(relative) = path.strip_prefix(&base) else {
                // Only test code may reach outside the census base: the
                // completeness check needs nothing from there.
                if strip_tests {
                    panic!("{} outside {}", path.display(), base.display());
                }
                continue;
            };
            let scope_id =
                explicit_scope.unwrap_or_else(|| prod_graph.ensure_module_scope(&mod_path));
            if !visited_mounts.insert((path.clone(), scope_id)) {
                continue;
            }
            visited_paths.insert(path.clone());
            let file = relative.to_string_lossy().replace('\\', "/");
            // A Windows checkout may use CRLF line endings; the census needles are LF.
            let raw = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
                .replace("\r\n", "\n");
            let text = without_test_items(&raw);
            let parsed = syn_census::parse_census_file(&text);
            for (child_path, child_kind, child_mod) in
                syn_census::mod_children(&path, kind, &mod_path, &parsed)
            {
                queue.push((child_path, child_kind, None, child_mod));
            }
            let scan = collect_file_scope_and_data(&parsed, scope_id, &mut prod_graph);
            prod_mounts.push((file.clone(), path.clone(), scan));
            if !strip_tests {
                prod_raw_mounts.push((file.clone(), path, kind, mod_path, raw));
            }
            prod_sources.entry(file).or_insert(text);
        }
        // Resolve include aliases across all discovered production files in
        // this target using the scoped fixed-point resolver shared with the
        // networking tripwire, then re-scan includes until both bindings and
        // reached files settle. Deleting this pass fails
        // `production_sources_from_follows_qualified_and_reexported_include_aliases`
        // and `census_keeps_aliases_isolated_across_sibling_modules`.
        let include_graph = syn_census::resolve_include_graph(&prod_graph);
        if last_include_graph.as_ref() != Some(&include_graph) {
            checked_mounts.clear();
            last_include_graph = Some(include_graph.clone());
        }
        for (idx, (_file, path, scan)) in prod_mounts.iter().enumerate() {
            if !checked_mounts.insert(idx) {
                continue;
            }
            for (inc_path, inc_kind, inc_scope, inc_mod) in
                syn_census::check_file_includes(path, scan, &include_graph, None)
            {
                let canon = fs::canonicalize(&inc_path)
                    .unwrap_or_else(|_| panic!("missing {}", inc_path.display()));
                if !visited_mounts.contains(&(canon, inc_scope)) {
                    queue.push((inc_path, inc_kind, Some(inc_scope), inc_mod));
                }
            }
        }
        if queue.is_empty() {
            break;
        }
    }
    if strip_tests {
        let mut file_scans: BTreeMap<String, Vec<FileScanData>> = BTreeMap::new();
        for (file, _path, scan) in prod_mounts {
            file_scans.entry(file).or_default().push(scan);
        }
        return Ok(WalkedTarget {
            sources: prod_sources,
            graph: prod_graph,
            file_scans,
        });
    }

    // Phase 2 (declared walk): extend the production set with modules and
    // includes declared under `#[cfg(test)]`. Test-only include aliases stay
    // scoped to their own Rust module/block and apply only to `#[cfg(test)]`
    // subtrees of production files and to test-only files, never to production
    // code.
    let mut sources = BTreeMap::new();
    let mut test_mounts: Vec<(PathBuf, FileScanData, bool)> = Vec::new();
    let mut all_graph = ScopeGraph::new(&CensusBindings::new());
    let mut visited_test_mounts: BTreeSet<(PathBuf, usize)> = BTreeSet::new();
    let mut test_queue: Vec<(PathBuf, ModDir, Option<usize>, ModPath)> = Vec::new();
    for (file, path, kind, mod_path, raw) in prod_raw_mounts {
        let parsed = syn_census::parse_census_file(&raw);
        for (child_path, child_kind, child_mod) in
            syn_census::mod_children(&path, kind, &mod_path, &parsed)
        {
            let canon = fs::canonicalize(&child_path)
                .unwrap_or_else(|_| panic!("missing {}", child_path.display()));
            if !visited_paths.contains(&canon) {
                test_queue.push((child_path, child_kind, None, child_mod));
            }
        }
        let scope_id = all_graph.ensure_module_scope(&mod_path);
        visited_test_mounts.insert((path.clone(), scope_id));
        let scan = collect_file_scope_and_data(&parsed, scope_id, &mut all_graph);
        test_mounts.push((path, scan, false));
        sources.entry(file).or_insert(raw);
    }
    let mut last_all_include_graph: Option<ResolvedScopeGraph> = None;
    let mut checked_test_mounts = BTreeSet::new();
    loop {
        while let Some((path, kind, explicit_scope, mod_path)) = test_queue.pop() {
            let path =
                fs::canonicalize(&path).unwrap_or_else(|_| panic!("missing {}", path.display()));
            let Ok(relative) = path.strip_prefix(&base) else {
                continue;
            };
            let scope_id =
                explicit_scope.unwrap_or_else(|| all_graph.ensure_module_scope(&mod_path));
            if !visited_test_mounts.insert((path.clone(), scope_id)) {
                continue;
            }
            if !visited_paths.insert(path.clone()) && explicit_scope.is_none() {
                continue;
            }
            let file = relative.to_string_lossy().replace('\\', "/");
            let raw = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
                .replace("\r\n", "\n");
            let parsed = syn_census::parse_census_file(&raw);
            for (child_path, child_kind, child_mod) in
                syn_census::mod_children(&path, kind, &mod_path, &parsed)
            {
                test_queue.push((child_path, child_kind, None, child_mod));
            }
            let scan = collect_file_scope_and_data(&parsed, scope_id, &mut all_graph);
            test_mounts.push((path, scan, true));
            sources.entry(file).or_insert(raw);
        }
        let all_include_graph = syn_census::resolve_include_graph(&all_graph);
        if last_all_include_graph.as_ref() != Some(&all_include_graph) {
            checked_test_mounts.clear();
            last_all_include_graph = Some(all_include_graph.clone());
        }
        for (idx, (path, scan, whole_file_is_test)) in test_mounts.iter().enumerate() {
            if !checked_test_mounts.insert(idx) {
                continue;
            }
            let filter = if *whole_file_is_test {
                None
            } else {
                Some(true)
            };
            for (inc_path, inc_kind, inc_scope, inc_mod) in
                syn_census::check_file_includes(path, scan, &all_include_graph, filter)
            {
                let canon = fs::canonicalize(&inc_path)
                    .unwrap_or_else(|_| panic!("missing {}", inc_path.display()));
                if !visited_test_mounts.contains(&(canon, inc_scope)) {
                    test_queue.push((inc_path, inc_kind, Some(inc_scope), inc_mod));
                }
            }
        }
        if test_queue.is_empty() {
            break;
        }
    }
    Err(sources)
}

/// A map of every file each crate compiles for production, keyed from the
/// crates directory, with every `#[cfg(test)]` item removed.
pub(super) fn production_sources() -> BTreeMap<String, String> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the crates directory");
    production_sources_from_crates(crates, &start_census_crate_roots(crates))
}

/// The library and binary roots the start census walks from, grouped by
/// Rust compilation target so include aliases stay within each target crate.
/// Deleting per-target separation fails
/// `census_keeps_aliases_isolated_across_same_package_targets`.
pub(super) fn start_census_crate_roots(crates: &Path) -> Vec<Vec<PathBuf>> {
    vec![
        vec![crates.join("elastos-server/src/lib.rs")],
        vec![crates.join("elastos-server/src/main.rs")],
        // Count the staged Runtime composition even before the installer can select it.
        vec![crates.join("elastos-server/src/server_infra/managed.rs")],
        vec![crates.join("elastos-runtime/src/lib.rs")],
        vec![crates.join("elastos-vz/src/lib.rs")],
        vec![crates.join("elastos-vz/src/bin/browser-vz-engine-supervisor.rs")],
        vec![crates.join("elastos-crosvm/src/lib.rs")],
    ]
}

/// Fallback comment/literal masker used only when `proc_macro2` rejects a
/// synthetic mutation snippet with unbalanced delimiters (such as a test that
/// comments out `call(` while leaving its closing `)`).
fn mask_comments_and_strings_unbalanced(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    let blank = |buf: &mut [u8], start: usize, end: usize| {
        for byte in &mut buf[start..end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    while i < bytes.len() {
        let rest = &text[i..];
        if rest.starts_with("//") {
            let start = i;
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            blank(&mut out, start, i);
            continue;
        }
        if rest.starts_with("/*") {
            let start = i;
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if text[i..].starts_with("/*") {
                    depth += 1;
                    i += 2;
                } else if text[i..].starts_with("*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            blank(&mut out, start, i);
            continue;
        }
        let prev_is_ident = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        let raw_prefix = if !prev_is_ident && (rest.starts_with("br") || rest.starts_with("cr")) {
            Some(2)
        } else if !prev_is_ident && rest.starts_with('r') {
            Some(1)
        } else {
            None
        };
        if let Some(prefix) = raw_prefix {
            let mut j = i + prefix;
            let mut hashes = 0usize;
            while j < bytes.len() && bytes[j] == b'#' {
                hashes += 1;
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"' {
                let start = i;
                j += 1;
                while j < bytes.len() {
                    if bytes[j] == b'"'
                        && j + 1 + hashes <= bytes.len()
                        && bytes[j + 1..j + 1 + hashes].iter().all(|&b| b == b'#')
                    {
                        j += 1 + hashes;
                        break;
                    }
                    j += 1;
                }
                blank(&mut out, start, j);
                i = j;
                continue;
            }
        }
        let quoted_prefix =
            if !prev_is_ident && (rest.starts_with("b\"") || rest.starts_with("c\"")) {
                Some(1)
            } else if rest.starts_with('"') {
                Some(0)
            } else {
                None
            };
        if let Some(prefix) = quoted_prefix {
            let start = i;
            let mut j = i + prefix + 1;
            while j < bytes.len() {
                if bytes[j] == b'\\' {
                    j = (j + 2).min(bytes.len());
                    continue;
                }
                if bytes[j] == b'"' {
                    j += 1;
                    break;
                }
                j += 1;
            }
            blank(&mut out, start, j);
            i = j;
            continue;
        }
        if rest.starts_with('\'') || (!prev_is_ident && rest.starts_with("b'")) {
            let start = i;
            let q = if rest.starts_with("b'") { i + 2 } else { i + 1 };
            let mut j = q;
            if j < bytes.len() && bytes[j] == b'\\' {
                j += 1;
                if j < bytes.len() && bytes[j] == b'u' && text[j + 1..].starts_with('{') {
                    if let Some(close) = text[j + 2..].find('}') {
                        j += 2 + close + 1;
                    }
                } else if j < bytes.len() && bytes[j] == b'x' {
                    j = (j + 3).min(bytes.len());
                } else if let Some(ch) = text[j..].chars().next() {
                    j += ch.len_utf8();
                }
            } else if let Some(ch) = text[j..].chars().next() {
                if ch != '\'' && ch != '\n' {
                    j += ch.len_utf8();
                }
            }
            if j > q && j < bytes.len() && bytes[j] == b'\'' {
                blank(&mut out, start, j + 1);
                i = j + 1;
                continue;
            }
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    String::from_utf8(out).expect("mask keeps UTF-8 positions")
}

pub(super) fn decoded_strings(text: &str) -> Vec<String> {
    syn_census::decoded_strings(text)
}

/// `text` with every item that is compiled only for tests removed.
pub(super) fn without_test_items(text: &str) -> String {
    syn_census::without_test_items(text)
}

/// Byte ranges occupied by test-only items, in source order.
pub(super) fn test_item_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    syn_census::test_item_ranges(text)
}

/// Where the `mod name;` children of one source file live.
#[derive(Clone, Copy)]
pub(super) enum ModDir {
    /// `lib.rs`, `main.rs` and `mod.rs`: beside the file.
    Beside,
    /// Any other module file: in a folder named after the file.
    Nested,
    /// A root with another name, a `#[path]` target or an included file:
    /// both folders are read and every file that exists is counted.
    Either,
}

/// Every file a `mod name;` declaration can load. A declared file that is
/// not on disk panics, so a production module never drops out silently.
pub(super) fn resolve_module_files(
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

pub(super) fn unparsed_module(path: &Path, line: usize) -> ! {
    panic!("unparsed module declaration at {}:{line}", path.display())
}

pub(super) fn unresolved_include(path: &Path, line: usize) -> ! {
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
    let source = "fn prod<'r#async>(_: &'r#async str) { let _ = ('\\x22', '\\u{7b}', 'é', b'\\''); let _ = c\"{\"; let _ = cr#\"{\"#; /* nested /* { */ */ /// doc {\n component.start_resident(&handle); }\n";
    let masked = syn_census::code_only_tokens(source)
        .expect("valid Rust source must be tokenized by proc_macro2 without fallback");
    assert_eq!(masked, code_only(source));
    assert_eq!(
        masked.matches('{').count(),
        1,
        "char, C-string, and comment braces must be masked:\n{masked}"
    );
    assert_eq!(
        masked.matches('}').count(),
        1,
        "char, C-string, and comment braces must be masked:\n{masked}"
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

/// A comma-less `#[cfg(test)]` match arm must not consume the next
/// production arm. Failing-first:
/// `test_item_filter_keeps_production_after_comma_less_cfg_test_match_arm`.
#[test]
fn test_item_filter_keeps_production_after_comma_less_cfg_test_match_arm() {
    let source = "fn prod(x: u8) { match x { #[cfg(test)] 0 => { hidden(); } _ => { component.start_resident(&handle); } } }\n";
    let filtered = without_test_items(source);
    assert!(
        filtered.contains("component.start_resident"),
        "comma-less test match arm must keep the next production arm:\n{filtered}"
    );
    assert!(
        !filtered.contains("hidden()"),
        "cfg(test) match arm must be stripped:\n{filtered}"
    );
}

/// A comment between a `#[cfg(test)]` element and its trailing comma must not
/// leave an orphan comma that breaks the next `syn::parse_file` call.
/// Failing-first: `test_item_filter_reparses_after_comment_before_trailing_comma`.
#[test]
fn test_item_filter_reparses_after_comment_before_trailing_comma() {
    let cases = [
        (
            "struct field with block comment before comma",
            concat!(
                "struct Example {\n",
                "    #[cfg(test)]\n",
                "    test_count: usize /* test only */ ,\n",
                "    live_count: usize,\n",
                "}\n",
                "fn production() { component.start_resident(&handle); }\n",
            ),
            "test_count",
            "live_count",
        ),
        (
            "struct field with line comment before comma",
            concat!(
                "struct Example {\n",
                "    #[cfg(test)]\n",
                "    test_count: usize // test only\n",
                "    ,\n",
                "    live_count: usize,\n",
                "}\n",
                "fn production() { component.start_resident(&handle); }\n",
            ),
            "test_count",
            "live_count",
        ),
        (
            "tuple struct field with comment before comma",
            concat!(
                "struct Pair(\n",
                "    #[cfg(test)]\n",
                "    usize /* test only */ ,\n",
                "    u8,\n",
                ");\n",
                "fn production() { component.start_resident(&handle); }\n",
            ),
            "usize",
            "u8",
        ),
        (
            "enum variant with comment before comma",
            concat!(
                "enum Clock {\n",
                "    #[cfg(test)]\n",
                "    Tokio { at: u8 } /* test only */ ,\n",
                "    System,\n",
                "}\n",
                "fn production() { component.start_resident(&handle); }\n",
            ),
            "Tokio",
            "System",
        ),
        (
            "fn parameter with comment before comma",
            concat!(
                "fn production(\n",
                "    #[cfg(test)]\n",
                "    hidden_arg: u8 /* test only */ ,\n",
                "    live_arg: u8,\n",
                ") { component.start_resident(&handle); }\n",
            ),
            "hidden_arg",
            "live_arg",
        ),
        (
            "call, method, array, tuple, struct literal, closure, match arm, struct pat",
            concat!(
                "fn production(s: S, x: u8) {\n",
                "    let S { #[cfg(test)] hidden_pat /* c */ , live_pat } = s;\n",
                "    let _ = call(#[cfg(test)] hidden_call /* c */ , live_call);\n",
                "    let _ = x.call(#[cfg(test)] hidden_method /* c */ , live_method);\n",
                "    let _ = [#[cfg(test)] hidden_elem /* c */ , live_elem];\n",
                "    let _ = (#[cfg(test)] hidden_tuple /* c */ , live_tuple);\n",
                "    let _ = S { #[cfg(test)] hidden_field: 1 /* c */ , live_field: 2 };\n",
                "    let _ = |#[cfg(test)] hidden_param: u8 /* c */ , live_param: u8| live_param;\n",
                "    match x {\n",
                "        #[cfg(test)]\n",
                "        0 => hidden_arm() /* c */ ,\n",
                "        _ => component.start_resident(&handle),\n",
                "    }\n",
                "}\n",
            ),
            "hidden_",
            "live_param",
        ),
    ];

    for (label, source, stripped, kept) in cases {
        let filtered = without_test_items(source);
        syn::parse_file(&filtered).unwrap_or_else(|err| {
            panic!("{label}: filtered source must reparse cleanly: {err}\n{filtered}")
        });
        assert!(
            !filtered.contains(stripped),
            "{label}: test-only token {stripped} must be stripped:\n{filtered}"
        );
        assert!(
            filtered.contains(kept),
            "{label}: production token {kept} must remain:\n{filtered}"
        );
        assert_eq!(
            sites("sample.rs", &filtered).len(),
            1,
            "{label}: production start site must remain:\n{filtered}"
        );
    }

    // Exercise the full `production_sources_from` walk that reparses the
    // filtered file to discover child modules.
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        concat!(
            "mod child;\n",
            "struct State {\n",
            "    #[cfg(test)]\n",
            "    test_only: usize /* keep test-only */ ,\n",
            "    live: usize,\n",
            "}\n",
        ),
    )
    .expect("write lib.rs");
    fs::write(dir.path().join("child.rs"), "pub fn ok() {}\n").expect("write child.rs");
    let sources = production_sources_from(dir.path(), vec![root]);
    assert!(sources.contains_key("lib.rs"), "{sources:?}");
    assert!(sources.contains_key("child.rs"), "{sources:?}");
    syn::parse_file(&sources["lib.rs"]).expect("walked lib.rs must parse as valid Rust");
}

/// UTF-8 BOM and shebang prefixes stripped by `syn::parse_file` must not shift
/// byte ranges in `test_item_ranges` or `without_test_items`. Also exercises
/// `test_item_ranges` unconditionally on every target OS.
/// Failing-first: `test_item_filter_preserves_byte_offsets_with_bom_and_shebang`.
#[test]
fn test_item_filter_preserves_byte_offsets_with_bom_and_shebang() {
    let cases = [
        (
            "utf8 bom prefix",
            "\u{feff}fn prod() { component.start_resident(&handle); }\n#[cfg(test)]\nfn hidden_test() {}\n",
        ),
        (
            "shebang prefix longer than production fn",
            "#!/usr/bin/env -S cargo +nightly -Zscript --quiet-extra-long-prefix\nfn prod() { component.start_resident(&handle); }\n#[cfg(test)]\nfn hidden_test() {}\n",
        ),
        (
            "bom plus shebang prefix",
            "\u{feff}#!/usr/bin/env rust-script-prefix\nfn prod() { component.start_resident(&handle); }\n#[cfg(test)]\nfn hidden_test() {}\n",
        ),
        (
            "shebang with crlf line endings",
            "#!/usr/bin/env rust-script\r\nfn prod() { component.start_resident(&handle); }\r\n#[cfg(test)]\r\nfn hidden_test() {}\r\n",
        ),
        (
            "bom plus inner attribute (not a shebang)",
            "\u{feff}#! /* note */ [allow(dead_code)]\nfn prod() { component.start_resident(&handle); }\n#[cfg(test)]\nfn hidden_test() {}\n",
        ),
    ];

    for (label, source) in cases {
        let ranges = test_item_ranges(source);
        assert_eq!(
            ranges.len(),
            1,
            "{label}: expected one test range: {ranges:?}"
        );
        let stripped_slice = &source[ranges[0].clone()];
        assert!(
            stripped_slice.starts_with("#[cfg(test)]") && stripped_slice.contains("hidden_test"),
            "{label}: test_item_ranges must slice the test item, got {stripped_slice:?}"
        );
        assert!(
            !stripped_slice.contains("fn prod") && !stripped_slice.contains("start_resident"),
            "{label}: test_item_ranges must not cover production source, got {stripped_slice:?}"
        );

        let filtered = without_test_items(source);
        syn::parse_file(&filtered).unwrap_or_else(|err| {
            panic!("{label}: filtered source must reparse cleanly: {err}\n{filtered}")
        });
        assert!(
            filtered.contains("fn prod()")
                && filtered.contains("component.start_resident(&handle)"),
            "{label}: production item must survive stripping:\n{filtered}"
        );
        assert!(
            !filtered.contains("hidden_test"),
            "{label}: test item must be stripped:\n{filtered}"
        );
        assert_eq!(
            sites("sample.rs", &filtered).len(),
            1,
            "{label}: production start site must remain:\n{filtered}"
        );
    }

    let inner_cfg_test =
        "\u{feff}#!/usr/bin/env rust-script\n#![cfg(test)]\nfn hidden_test() { component.start_resident(&handle); }\n";
    assert_eq!(
        test_item_ranges(inner_cfg_test),
        vec![0..inner_cfg_test.len()]
    );
    let filtered_inner = without_test_items(inner_cfg_test);
    assert!(
        !filtered_inner.contains("hidden_test") && !filtered_inner.contains("start_resident"),
        "inner cfg(test) with BOM and shebang must strip the whole file:\n{filtered_inner}"
    );
    syn::parse_file(&filtered_inner).expect("blanked inner cfg(test) file must parse");

    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        "\u{feff}#!/usr/bin/env -S cargo +nightly -Zscript --long-shebang\nfn prod() { component.start_resident(&handle); }\n#[cfg(test)]\nmod tests { fn hidden() {} }\n",
    )
    .expect("write lib.rs");
    let sources = production_sources_from(dir.path(), vec![root]);
    let walked = &sources["lib.rs"];
    assert!(
        walked.contains("component.start_resident(&handle)"),
        "{walked}"
    );
    assert!(!walked.contains("fn hidden"), "{walked}");
}

/// `#[cfg(test)]` generic parameters (type, lifetime, const, and `for<...>`)
/// and `#[cfg(test)]` `syn::*::Verbatim` items/expressions (such as grouped
/// absolute imports, macro 2.0 items, and `become`) must be stripped while
/// adjacent production code survives and reparses cleanly.
/// Failing-first: `test_item_filter_strips_cfg_test_generics_and_verbatim_items`.
#[test]
fn test_item_filter_strips_cfg_test_generics_and_verbatim_items() {
    // Confirm `syn` produces `Verbatim` for these forms so the test exercises
    // the verbatim attribute path rather than ordinary AST nodes.
    let parsed_use =
        syn::parse_file("#[cfg(test)]\nuse {::tokio::net as n};\n").expect("grouped use parses");
    assert!(
        matches!(&parsed_use.items[0], syn::Item::Verbatim(_)),
        "expected syn::Item::Verbatim for cfg(test) grouped absolute use"
    );
    let parsed_macro2 =
        syn::parse_file("#[cfg(test)]\npub macro m() { component.start_resident(&handle) }\n")
            .expect("macro 2.0 parses");
    assert!(
        matches!(&parsed_macro2.items[0], syn::Item::Verbatim(_)),
        "expected syn::Item::Verbatim for cfg(test) macro 2.0"
    );
    let parsed_become =
        syn::parse_file("fn prod() { #[cfg(test)] become component.start_resident(&handle); }\n")
            .expect("become parses");
    let syn::Item::Fn(item_fn) = &parsed_become.items[0] else {
        panic!("expected fn item");
    };
    assert!(
        matches!(
            &item_fn.block.stmts[0],
            syn::Stmt::Expr(syn::Expr::Verbatim(_), _)
        ),
        "expected syn::Expr::Verbatim for cfg(test) become"
    );

    let cases = [
        (
            "struct generic param first with comment before comma",
            concat!(
                "struct Example<\n",
                "    #[cfg(test)]\n",
                "    Hidden = std::net::TcpStream /* test only */ ,\n",
                "    Live = (),\n",
                ">(Live);\n",
                "fn production() { component.start_resident(&handle); }\n",
            ),
            "TcpStream",
            "Live",
        ),
        (
            "struct generic param last comma-less",
            concat!(
                "struct Example<Live, #[cfg(test)] Hidden = std::net::TcpStream>(Live);\n",
                "fn production() { component.start_resident(&handle); }\n",
            ),
            "TcpStream",
            "Live",
        ),
        (
            "sole generic param on struct and fn",
            concat!(
                "struct Sole<#[cfg(test)] Hidden = std::net::TcpStream>;\n",
                "fn production<#[cfg(test)] Hidden: From<std::net::TcpStream>>() {\n",
                "    component.start_resident(&handle);\n",
                "}\n",
            ),
            "TcpStream",
            "Sole",
        ),
        (
            "enum, union, trait, type, impl, const generic, and bound lifetimes",
            concat!(
                "enum E<#[cfg(test)] Hidden = std::net::TcpStream, Live = ()> { A(Live) }\n",
                "union U<#[cfg(test)] Hidden: Copy = std::net::TcpStream, Live: Copy = u8> { v: Live }\n",
                "trait Tr<#[cfg(test)] Hidden = std::net::TcpStream, Live = ()> { fn ok(&self) -> Live; }\n",
                "type Alias<#[cfg(test)] Hidden = std::net::TcpStream, Live = ()> = Live;\n",
                "impl<#[cfg(test)] Hidden = std::net::TcpStream, Live> E<Live> {\n",
                "    fn m<#[cfg(test)] Hidden2 = std::net::TcpStream>(&self) {}\n",
                "}\n",
                "struct ConstG<#[cfg(test)] const HIDDEN: usize = { component.start_resident(&handle); 1 }, const LIVE: usize = 2>;\n",
                "struct Life<'a, #[cfg(test)] 'hidden>(&'a str);\n",
                "type Hrtb = for<'a, #[cfg(test)] 'hidden> fn(&'a str);\n",
                "fn production() { component.start_resident(&handle); }\n",
            ),
            "Hidden",
            "LIVE",
        ),
        (
            "cfg(test) grouped absolute use verbatim item",
            concat!(
                "#[cfg(test)]\n",
                "use {::tokio::net as n};\n",
                "fn production() { component.start_resident(&handle); }\n",
            ),
            "tokio",
            "fn production()",
        ),
        (
            "multi-attr cfg(test) grouped absolute use verbatim item",
            concat!(
                "/// doc comment\n",
                "#[allow(unused)]\n",
                "#[cfg(test)]\n",
                "pub use {::std::include as pull};\n",
                "fn production() { component.start_resident(&handle); }\n",
            ),
            "include",
            "fn production()",
        ),
        (
            "cfg(test) macro 2.0 verbatim item",
            concat!(
                "#[cfg(test)]\n",
                "pub macro hidden_mac() { component.start_resident(&handle) }\n",
                "fn production() { component.start_resident(&handle); }\n",
            ),
            "hidden_mac",
            "fn production()",
        ),
        (
            "cfg(test) become verbatim statement and tuple element",
            concat!(
                "fn production() {\n",
                "    #[cfg(test)]\n",
                "    become hidden_call();\n",
                "    let _ = (1, #[cfg(test)] become hidden_tuple());\n",
                "    component.start_resident(&handle);\n",
                "}\n",
            ),
            "hidden_",
            "component.start_resident",
        ),
    ];

    for (label, source, stripped, kept) in cases {
        let filtered = without_test_items(source);
        syn::parse_file(&filtered).unwrap_or_else(|err| {
            panic!("{label}: filtered source must reparse cleanly: {err}\n{filtered}")
        });
        assert!(
            !filtered.contains(stripped),
            "{label}: test-only token {stripped} must be stripped:\n{filtered}"
        );
        assert!(
            filtered.contains(kept),
            "{label}: production token {kept} must remain:\n{filtered}"
        );
        assert_eq!(
            sites("sample.rs", &filtered).len(),
            1,
            "{label}: production start site must remain:\n{filtered}"
        );
    }

    // Positive controls: `#[cfg(not(test))]` and `#[cfg(any(test, unix))]` on
    // generic params and `Item::Verbatim` remain in production text.
    for attr in ["#[cfg(not(test))]", "#[cfg(any(test, unix))]"] {
        let generic = format!("struct Keep<{attr} T = std::net::TcpStream>;\n");
        let filtered_generic = without_test_items(&generic);
        assert!(
            filtered_generic.contains("TcpStream"),
            "{attr} generic param must remain in production:\n{filtered_generic}"
        );
        let verbatim = format!("{attr}\nuse {{::tokio::net as n}};\n");
        let filtered_verbatim = without_test_items(&verbatim);
        assert!(
            filtered_verbatim.contains("tokio"),
            "{attr} grouped absolute use must remain in production:\n{filtered_verbatim}"
        );
    }

    // BOM + shebang + verbatim test item preserves exact byte ranges.
    let with_prefix = "\u{feff}#!/usr/bin/env rust-script\nfn prod() { component.start_resident(&handle); }\n#[cfg(test)]\nuse {::tokio::net as n};\n";
    let ranges = test_item_ranges(with_prefix);
    assert_eq!(ranges.len(), 1, "{ranges:?}");
    let slice = &with_prefix[ranges[0].clone()];
    assert!(
        slice.starts_with("#[cfg(test)]") && slice.contains("::tokio::net"),
        "expected verbatim range, got {slice:?}"
    );
    assert!(!slice.contains("start_resident"), "{slice:?}");
}
