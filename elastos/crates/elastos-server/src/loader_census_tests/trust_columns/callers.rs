//! The callers of the loaders and the checks on them.

use super::*;

/// Direct production callers for rows whose binary check can be in a caller.
/// An absent check records the value of that caller's path to the spawn.
pub(super) struct CallerPath {
    pub(super) row_file: &'static str,
    pub(super) row_function: &'static str,
    pub(super) caller_file: &'static str,
    pub(super) caller_function: &'static str,
    pub(super) check: Option<String>,
}

pub(super) fn caller_paths() -> Vec<CallerPath> {
    let infra = "elastos-server/src/server_infra.rs";
    let host = "elastos-server/src/provider_host.rs";
    let runtime = "elastos-server/src/protected_content_runtime/custody.rs";
    vec![
        // Both direct callers of the custody spawn are custody.rs
        // registrations that check nothing themselves.
        CallerPath {
            row_file: runtime,
            row_function: "spawn_custody_provider",
            caller_file: runtime,
            caller_function: "register_custody_provider",
            check: None,
        },
        CallerPath {
            row_file: runtime,
            row_function: "spawn_custody_provider",
            caller_file: runtime,
            caller_function: "register_custody_host_provider",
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

pub(super) fn production_callers(
    sources: &BTreeMap<String, String>,
    function: &str,
) -> BTreeSet<(String, String)> {
    callers_in(sources, function, |file| {
        file.starts_with("elastos-server/src/")
    })
}

pub(super) fn callers_in(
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
pub(super) fn legacy_launcher_names() -> [&'static str; 6] {
    [
        "CapsuleIoBridge",
        "CapsuleManager",
        "ElastosRuntime",
        "RequestHandler",
        "ShellManager",
        "prepare_fetched_capsule",
    ]
}

pub(super) fn assert_legacy_launchers_unreachable(sources: &BTreeMap<String, String>) {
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

pub(super) fn assert_caller_paths(sources: &BTreeMap<String, String>) {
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
        // Caller checks are inputs. Each of these spawn functions admits
        // against the release even when its caller does not check the path.
        assert_eq!(column.trust_root, "release-signature");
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
