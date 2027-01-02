//! The checks on the resources that a bundle asks for or provides.

use super::*;

/// The path rules of `ResourceId::normalize` (elastos-runtime
/// `capability/token.rs`): after the scheme, drop empty and `.` segments.
/// The ask guard uses it to tell a spelling the Runtime's own normalizer
/// rewrites from one it compares as written. A `..` segment stays: the
/// Runtime's own matcher keeps it too, and it covers no Runtime-owned name.
pub(super) fn normalize_resource_path(resource: &str) -> String {
    match resource.find("://") {
        Some(scheme_end) => {
            let (scheme, rest) = resource.split_at(scheme_end + 3);
            let segments: Vec<&str> = rest
                .split('/')
                .filter(|segment| !segment.is_empty() && *segment != ".")
                .collect();
            format!("{scheme}{}", segments.join("/"))
        }
        None => resource.to_string(),
    }
}

/// Ask characters after the scheme separator. Query and fragment markers
/// have a separate guard so each parser boundary has a direct regression test.
pub(super) fn ask_path_characters(rest: &str) -> bool {
    !rest.is_empty()
        && rest.split('/').all(|segment| segment != "..")
        && rest.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'-' | b'_' | b'.' | b'/' | b'*')
        })
}

pub(super) fn ask_has_query_or_fragment(resource: &str) -> bool {
    resource.contains(['?', '#'])
}

pub(super) fn ask_has_final_wildcard(rest: &str) -> bool {
    !rest.contains('*')
        || rest
            .strip_suffix("/*")
            .is_some_and(|base| !base.contains('*'))
}

pub(crate) fn ask_is_canonical(resource: &str) -> bool {
    if let Some(rest) = resource.strip_prefix("elastos://") {
        return rest != "*" && !rest.is_empty() && normalize_resource_path(resource) == resource;
    }
    let Some(rest) = resource.strip_prefix("localhost://") else {
        return false;
    };
    if rest.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return false;
    }
    localhost::rooted_localhost_uri(resource).as_deref() == Some(resource)
        || (localhost::parse_local_service_uri(resource).is_some()
            && !ask_has_query_or_fragment(rest)
            && ask_has_final_wildcard(rest))
}

pub(super) fn ask_refusal(resource: &str) -> String {
    if resource
        .strip_prefix("localhost://")
        .and_then(|rest| rest.split('/').next())
        .is_some_and(localhost::is_elastos_network_name)
    {
        format!("ask {resource:?} requires elastos://")
    } else if ask_matches_runtime_resource(resource) {
        format!("ask {resource:?} names a resource reserved for Runtime")
    } else {
        format!("ask {resource:?} must use a canonical resource name")
    }
}

/// The Runtime backend predicate owns backend names. Localhost storage belongs
/// to the Runtime at the elastos root, including all descendants. Canonical,
/// lowercase asks make this comparison independent of filesystem case rules.
pub(super) fn ask_reaches_a_runtime_resource(resource: &str) -> bool {
    if ask_has_query_or_fragment(resource) {
        return true;
    }
    let Some(rest) = resource
        .strip_prefix("elastos://")
        .or_else(|| resource.strip_prefix("localhost://"))
    else {
        return true;
    };
    if !ask_path_characters(rest) || !ask_has_final_wildcard(rest) || !ask_is_canonical(resource) {
        return true;
    }
    ask_matches_runtime_resource(resource)
}

pub(crate) fn ask_matches_runtime_resource(resource: &str) -> bool {
    if localhost::is_system_only_backend_resource(resource) {
        return true;
    }
    resource.strip_prefix("localhost://").is_some_and(|rest| {
        let name = rest.split('/').next().unwrap_or_default();
        name == "*" || name.eq_ignore_ascii_case("elastos")
    })
}

/// Admission and installation must agree on the single name a provider owns.
/// Keep the signed spelling on the surface, including a legacy service alias.
pub(super) fn provides_names_a_scoped_resource(provides: &str) -> Result<&str, String> {
    let invalid = || format!("provides {provides:?} must name one service, with an optional /*");
    let rest = provides
        .strip_prefix("localhost://")
        .or_else(|| provides.strip_prefix("elastos://"))
        .ok_or_else(invalid)?;
    let name = rest.strip_suffix("/*").unwrap_or(rest);
    if localhost::is_localhost_root_name(name) {
        return Err(format!("provides {provides:?} names a Home folder"));
    }
    if provides.starts_with("localhost://") && localhost::is_elastos_network_name(name) {
        return Err(format!("provides {provides:?} requires elastos://"));
    }
    if !provider_name_grammar(name) {
        return Err(invalid());
    }
    if localhost::is_system_only_backend_resource(provides) {
        return Err(format!("provides {provides:?} names a system-only service"));
    }
    if elastos_runtime::provider::scheme_is_reserved(name) {
        return Err(format!("provider_scheme_reserved: {name}"));
    }
    if !provides_is_carrier(provides)
        && localhost::parse_local_service_uri(&localhost::canonicalize_resource_uri(provides))
            .is_none()
    {
        return Err(invalid());
    }
    Ok(name)
}

/// The provider-name grammar of the provides allowlist: one lowercase ASCII
/// name, `[a-z][a-z0-9-]{0,62}`.
pub(super) fn provider_name_grammar(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= 63
        && matches!(chars.next(), Some(first) if first.is_ascii_lowercase())
        && chars.all(|rest| rest.is_ascii_lowercase() || rest.is_ascii_digit() || rest == '-')
}
