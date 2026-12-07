//! Every explicit method/path registration needs a reviewed gate row.
//! Source scanning includes feature and test routes, independent of this build's cfg.
use crate::start_census_tests::code_only;
use std::collections::BTreeMap;

const SOURCES: &[(&str, &str)] = &[
    ("gateway.rs", include_str!("../gateway.rs")),
    ("server.rs", include_str!("../server.rs")),
    ("agent_plane.rs", include_str!("../agent_plane.rs")),
    (
        "gateway_local_control.rs",
        include_str!("../gateway_local_control.rs"),
    ),
    // Both server and local control merge this authenticated helper router.
    ("routes.rs", include_str!("../routes.rs")),
];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Route {
    file: String,
    method: String,
    path: String,
    handler: String,
}

fn close(code: &str, open: usize) -> usize {
    let mut depth = 0;
    for (offset, byte) in code.bytes().enumerate().skip(open) {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return offset;
                }
            }
            _ => {}
        }
    }
    panic!("unclosed route expression");
}

fn path_value(expression: &str) -> String {
    let expression = expression.trim();
    if expression.starts_with('"') {
        return serde_json::from_str(expression).expect("literal route path");
    }
    let (source, name) = if let Some(name) = expression.strip_prefix("crate::custody_surface::") {
        (include_str!("../../custody_surface.rs"), name)
    } else {
        assert_eq!(expression, "HOME_ROUTE", "unresolved route constant");
        (include_str!("../gateway.rs"), expression)
    };
    let marker = format!("const {name}:");
    let after = source
        .split_once(&marker)
        .expect("route constant definition")
        .1;
    let value = after
        .split_once('=')
        .expect("constant value")
        .1
        .split(';')
        .next()
        .unwrap()
        .trim();
    serde_json::from_str(value).expect("constant literal path")
}

fn registrations(file: &str, text: &str) -> Vec<Route> {
    let code = code_only(text);
    let mut rows = Vec::new();
    let mut from = 0;
    while let Some(offset) = code[from..].find(".route") {
        let at = from + offset + ".route".len();
        from = at;
        let open = at + code[at..].len() - code[at..].trim_start().len();
        if code.as_bytes().get(open) != Some(&b'(') {
            continue;
        }
        let end = close(&code, open);
        let comma = code[open + 1..end].find(',').expect("route path separator") + open + 1;
        let path = path_value(&text[open + 1..comma]);
        let mut cursor = comma + 1;
        let mut methods = 0;
        while cursor < end {
            let Some(relative) = code[cursor..end].find('(') else {
                break;
            };
            let open = cursor + relative;
            let prefix = code[cursor..open].trim_end();
            let name = prefix
                .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                .unwrap();
            let method_end = close(&code, open);
            assert!(method_end < end, "method outside route");
            if name == "layer" {
                cursor = method_end + 1;
                continue;
            }
            assert!(
                ["get", "post", "put", "delete", "patch", "head", "options", "trace"]
                    .contains(&name),
                "unrecognized method router {file}: {prefix}"
            );
            let handler = code[open + 1..method_end]
                .trim()
                .trim_end_matches(',')
                .trim();
            let handler = if handler.starts_with("move ") || handler.starts_with('|') {
                "closure"
            } else {
                handler
            };
            rows.push(Route {
                file: file.into(),
                method: name.to_ascii_uppercase(),
                path: path.clone(),
                handler: handler.into(),
            });
            methods += 1;
            cursor = method_end + 1;
        }
        assert!(methods > 0, "route without a method: {file} {path}");
        from = end + 1;
    }
    // Axum GET also serves HEAD unless an explicit HEAD handler owns the path.
    let implicit_heads: Vec<_> = rows
        .iter()
        .filter(|route| {
            route.method == "GET"
                && !rows
                    .iter()
                    .any(|other| other.path == route.path && other.method == "HEAD")
        })
        .cloned()
        .map(|mut route| {
            route.method = "HEAD".into();
            route
        })
        .collect();
    rows.extend(implicit_heads);
    rows
}

fn listed() -> BTreeMap<Route, (String, String)> {
    let mut rows = BTreeMap::new();
    for line in include_str!("route_census.tsv")
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
    {
        let columns: Vec<_> = line.split('\t').collect();
        assert_eq!(columns.len(), 6, "census row: {line}");
        let route = Route {
            file: columns[0].into(),
            method: columns[1].into(),
            path: columns[2].into(),
            handler: columns[3].into(),
        };
        assert!(
            !columns[4].is_empty() && !columns[5].is_empty(),
            "gate and reason required: {line}"
        );
        assert!(
            rows.insert(route, (columns[4].into(), columns[5].into()))
                .is_none(),
            "duplicate census row: {line}"
        );
    }
    rows
}

#[test]
fn every_registered_route_has_a_gate_row() {
    let mut found = BTreeMap::new();
    for (file, _) in SOURCES {
        let current = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src/api")
                .join(file),
        )
        .expect("registered route source");
        let text = current.as_str();
        let text = if *file == "routes.rs" {
            text.split("pub(crate) async fn community_status(")
                .next()
                .unwrap()
        } else {
            text
        };
        for route in registrations(file, text) {
            *found.entry(route).or_insert(0usize) += 1;
        }
    }
    assert!(
        found.values().all(|count| *count == 1),
        "duplicate registrations need a separate surface: {found:?}"
    );
    let listed = listed();
    let missing: Vec<_> = found
        .keys()
        .filter(|route| !listed.contains_key(*route))
        .collect();
    let stale: Vec<_> = listed
        .keys()
        .filter(|route| !found.contains_key(*route))
        .collect();
    assert!(
        missing.is_empty() && stale.is_empty(),
        "unlisted routes: {missing:#?}\nstale rows: {stale:#?}"
    );
}

#[test]
fn parser_counts_methods_and_rejects_an_unlisted_route() {
    let found = registrations(
        "gateway.rs",
        "Router::new().route(\"/api/fake-census-proof\", get(fake).post(fake_post))",
    );
    assert_eq!(found.len(), 3);
    assert!(found.iter().all(|route| !listed().contains_key(route)));
    assert_eq!(
        registrations(
            "gateway.rs",
            "// .route(\"/fake\", get(fake))\nlet example = r#\".route(\"/fake\", get(fake))\"#;"
        ),
        vec![]
    );
    assert_eq!(
        registrations("gateway.rs", ".route(HOME_ROUTE, get(home))")[0].path,
        "/home/"
    );
}

fn function_body<'a>(text: &'a str, name: &str) -> &'a str {
    let code = code_only(text);
    let start = code
        .find(&format!("fn {name}("))
        .expect("listed exemption function");
    let open = code[start..].find('{').unwrap() + start;
    let mut depth = 0;
    for (at, byte) in code.bytes().enumerate().skip(open) {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return &text[open..=at];
                }
            }
            _ => {}
        }
    }
    panic!("unclosed exemption function");
}

#[test]
fn front_door_exemptions_are_counted_with_their_conditions() {
    use sha2::{Digest, Sha256};
    let text = include_str!("../gateway_frontdoor.rs");
    for line in include_str!("frontdoor_exemptions.tsv")
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
    {
        let columns: Vec<_> = line.split('\t').collect();
        assert_eq!(columns.len(), 5);
        let body = function_body(text, columns[0]);
        // The literal table counts paths, methods, prefixes and shape segments.
        // The digest pins the boolean conditions too: broadening a prefix or
        // dropping a method/peer guard needs an explicit review of this table.
        let normalized: String = body.chars().filter(|c| !c.is_whitespace()).collect();
        assert_eq!(
            hex::encode(Sha256::digest(normalized)),
            columns[2],
            "{} exemption conditions changed",
            columns[0]
        );
        let count = body.bytes().filter(|byte| *byte == b'"').count() / 2;
        assert_eq!(
            count,
            columns[1].parse::<usize>().unwrap(),
            "{} exemption count",
            columns[0]
        );
        let literals = body
            .split('"')
            .enumerate()
            .filter(|(index, _)| index % 2 == 1)
            .map(|(_, value)| value)
            .collect::<Vec<_>>()
            .join(" | ");
        assert_eq!(literals, columns[3], "{} exemption entries", columns[0]);
        assert!(!columns[4].is_empty(), "exemption reason");
    }
    assert_eq!(
        include_str!("frontdoor_exemptions.tsv")
            .lines()
            .filter(|line| !line.starts_with('#') && !line.is_empty())
            .count(),
        4
    );
}

#[test]
fn seeded_handler_gate_calls_stay_present() {
    // These are direct calls read from the original handler bodies. The
    // route-layer column covers handlers which forward to other functions.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api");
    for (_, (_, reason)) in listed() {
        let Some((_, handler)) = reason.split_once("Handler ") else {
            continue;
        };
        let Some((place, calls)) = handler.split_once(" calls ") else {
            continue;
        };
        let (file, name) = place.split_once("::").expect("handler source");
        let text = std::fs::read_to_string(root.join(file)).expect("handler file");
        let body = code_only(function_body(&text, name));
        for gate in calls.trim_end_matches('.').split(", ") {
            assert!(
                body.contains(&format!("{gate}(")),
                "{file}::{name} lost listed gate {gate}"
            );
        }
    }
}

#[test]
fn front_door_bypass_predicates_and_merged_helpers_stay_listed() {
    let code = code_only(include_str!("../gateway_frontdoor.rs"));
    let admission = function_body(&code, "gateway_admission");
    let condition = admission
        .split_once("if !public")
        .expect("launch admission condition")
        .1
        .split('{')
        .next()
        .unwrap();
    let condition: String = condition.chars().filter(|c| !c.is_whitespace()).collect();
    assert_eq!(condition, "&&!sign_in&&!wallet_attempt&&!ticket&&!walletconnect_transport&&!runtime_session&&!cli_mint_request");
    for file in ["server.rs", "gateway_local_control.rs"] {
        let text = SOURCES.iter().find(|(name, _)| *name == file).unwrap().1;
        assert_eq!(
            code_only(text)
                .matches("routes::community_status_router(")
                .count(),
            1,
            "{file} merged helper"
        );
    }
}

#[test]
fn each_named_gate_exists_in_the_current_boundary_sources() {
    let gates = [
        include_str!("../gateway_frontdoor.rs"),
        include_str!("../middleware.rs"),
        include_str!("../handlers/attach.rs"),
        include_str!("../agent_plane.rs"),
        include_str!("../routes.rs"),
    ]
    .join("\n");
    let code = code_only(&gates);
    for (_, (gate, _)) in listed() {
        assert!(
            gate == "public" || code.contains(&format!("fn {gate}(")),
            "unknown route gate {gate}"
        );
    }
}

// Every client constructed in a production file that sends a Home bearer is
// constrained, including clients constructed in a different function from send.
// production_sources removes cfg(test) items; code_only removes comments/strings.
fn client_builder_chain(code: &str, at: usize) -> Vec<(&str, &str)> {
    let open = at + code[at..].find('(').expect("client constructor call");
    let mut cursor = close(code, open) + 1;
    let mut methods = Vec::new();
    loop {
        cursor += code[cursor..].len() - code[cursor..].trim_start().len();
        if code.as_bytes().get(cursor) != Some(&b'.') {
            break;
        }
        let name_start = cursor + 1;
        let name_end = name_start
            + code[name_start..]
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(code.len() - name_start);
        let open = name_end + code[name_end..].len() - code[name_end..].trim_start().len();
        if code.as_bytes().get(open) != Some(&b'(') {
            break;
        }
        let end = close(code, open);
        methods.push((&code[name_start..name_end], code[open + 1..end].trim()));
        cursor = end + 1;
    }
    methods
}

fn home_bearer_client_violations(raw: &str) -> Vec<String> {
    let code = code_only(raw);
    let sends_home_bearer = [".header", ".insert"].iter().any(|method| {
        code.match_indices(*method).any(|(at, _)| {
            let after = at + method.len();
            let open = after + code[after..].len() - code[after..].trim_start().len();
            code.as_bytes().get(open) == Some(&b'(')
                && raw[open + 1..]
                    .trim_start()
                    .starts_with("\"x-elastos-home-token\"")
        })
    });
    if !sends_home_bearer {
        return Vec::new();
    }
    let mut violations = Vec::new();
    for constructor in [
        "reqwest_client_builder(",
        "reqwest_loopback_client_builder(",
        "reqwest_blocking_client_builder(",
        "reqwest_client(",
        "Client::builder(",
        "Client::new(",
    ] {
        for (at, _) in code.match_indices(constructor) {
            let methods = client_builder_chain(&code, at);
            let canonical = constructor == "reqwest_loopback_client_builder(";
            let explicitly_safe = methods.contains(&("no_proxy", ""))
                && methods.contains(&("redirect", "reqwest::redirect::Policy::none()"));
            let overrides_policy = methods.iter().any(|(name, args)| {
                *name == "proxy"
                    || *name == "redirect" && *args != "reqwest::redirect::Policy::none()"
            });
            if (!canonical && !explicitly_safe) || overrides_policy {
                violations.push(format!(
                    "{}: {constructor}",
                    crate::start_census_tests::enclosing_fn(&code, at)
                ));
            }
        }
    }
    violations
}

#[test]
fn home_bearer_clients_have_loopback_transport_authority() {
    let mut violations = Vec::new();
    let sources = crate::start_census_tests::production_sources();
    for (file, raw) in &sources {
        for violation in home_bearer_client_violations(raw) {
            violations.push(format!("{file}: {violation}"));
        }
    }
    assert!(
        violations.is_empty(),
        "Home bearer client bypasses loopback policy: {violations:?}"
    );
    let tls = code_only(&sources["elastos-server/src/tls_provider.rs"]);
    let helper = tls
        .split_once("fn reqwest_loopback_client_builder()")
        .expect("canonical loopback builder")
        .1;
    let helper = helper.split('}').next().unwrap();
    assert!(helper.contains("reqwest_client_builder()"));
    assert!(helper.contains(".no_proxy()"));
    assert!(helper.contains(".redirect(reqwest::redirect::Policy::none())"));
}

#[test]
fn home_bearer_client_census_rejects_unsafe_chains_and_ignores_comments() {
    let unsafe_client = r#"
        fn sender() {
            let client = crate::tls_provider::reqwest_client_builder().build()?;
            client.get(url).header("x-elastos-home-token", token).send().await?;
        }
    "#;
    assert_eq!(home_bearer_client_violations(unsafe_client).len(), 1);
    let safe_client = unsafe_client.replace(
        "reqwest_client_builder()",
        "reqwest_loopback_client_builder()",
    );
    assert!(home_bearer_client_violations(&safe_client).is_empty());
    let no_proxy_only = unsafe_client.replace(".build()", ".no_proxy().build()");
    assert_eq!(
        home_bearer_client_violations(&no_proxy_only).len(),
        1,
        "redirects also need refusal"
    );
    let comment_only = format!("/* {unsafe_client} */");
    assert!(home_bearer_client_violations(&comment_only).is_empty());
    let string_only = format!("const DOC: &str = {unsafe_client:?};");
    assert!(home_bearer_client_violations(&string_only).is_empty());
    let decoy = unsafe_client.replace(
        ".build()",
        "/* .no_proxy().redirect(reqwest::redirect::Policy::none()) */.build()",
    );
    assert_eq!(home_bearer_client_violations(&decoy).len(), 1);
    let nested_decoy = unsafe_client.replace(".build()", ".timeout({ another.no_proxy().redirect(reqwest::redirect::Policy::none()); duration }).build()");
    assert_eq!(home_bearer_client_violations(&nested_decoy).len(), 1);
    let overwritten = safe_client.replace(
        ".build()",
        ".redirect(reqwest::redirect::Policy::limited(3)).build()",
    );
    assert_eq!(home_bearer_client_violations(&overwritten).len(), 1);
    let explicit = unsafe_client.replace(
        ".build()",
        ".no_proxy().redirect(reqwest::redirect::Policy::none()).build()",
    );
    assert!(home_bearer_client_violations(&explicit).is_empty());
}
