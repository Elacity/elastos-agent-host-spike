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

fn without_test_modules(text: &str) -> String {
    let code = code_only(text);
    let mut bytes = text.as_bytes().to_vec();
    for (start, _) in code.match_indices("#[") {
        let Some(end) = code[start..].find(']').map(|end| start + end) else {
            continue;
        };
        let attr: String = code[start..=end]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if attr != "#[cfg(test)]" {
            continue;
        }
        let after = code[end + 1..].trim_start();
        let after = after
            .strip_prefix("pub(crate) ")
            .or_else(|| after.strip_prefix("pub "))
            .unwrap_or(after);
        if !after.starts_with("mod ") {
            continue;
        }
        let open = code[end + 1..].find('{').unwrap() + end + 1;
        let mut depth = 0;
        for (at, byte) in code.bytes().enumerate().skip(open) {
            if byte == b'{' {
                depth += 1;
            }
            if byte == b'}' {
                depth -= 1;
                if depth == 0 {
                    for byte in &mut bytes[start..=at] {
                        if *byte != b'\n' {
                            *byte = b' ';
                        }
                    }
                    break;
                }
            }
        }
    }
    String::from_utf8(bytes).expect("source remains UTF-8")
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
        let text = without_test_modules(&current);
        for route in registrations(file, &text) {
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

fn exemption_matches(text: &str, columns: &[&str]) -> bool {
    use sha2::{Digest, Sha256};
    let body = function_body(text, columns[1]);
    let normalized: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let literals = body
        .split('"')
        .enumerate()
        .filter(|(index, _)| index % 2 == 1)
        .map(|(_, value)| value)
        .collect::<Vec<_>>()
        .join(" | ");
    hex::encode(Sha256::digest(normalized)) == columns[3]
        && body.bytes().filter(|byte| *byte == b'"').count() / 2
            == columns[2].parse::<usize>().unwrap()
        && literals == columns[4]
        && !columns[5].is_empty()
}

#[test]
fn front_door_exemptions_are_counted_with_their_conditions() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api");
    let mut count = 0;
    for line in include_str!("frontdoor_exemptions.tsv")
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
    {
        let columns: Vec<_> = line.split('\t').collect();
        assert_eq!(columns.len(), 6);
        let text = std::fs::read_to_string(root.join(columns[0])).unwrap();
        assert!(
            exemption_matches(&text, &columns),
            "{}::{} exemption changed",
            columns[0],
            columns[1]
        );
        let body = function_body(&text, columns[1]);
        let planted = text.replacen(body, &format!("{{ return true; {}", &body[1..]), 1);
        assert!(
            !exemption_matches(&planted, &columns),
            "{} mutation escaped",
            columns[1]
        );
        count += 1;
    }
    assert_eq!(count, 8);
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

fn bypass_bindings(text: &str) -> Vec<String> {
    let body = function_body(text, "gateway_admission");
    let code = code_only(body);
    let names = [
        "public",
        "sign_in",
        "wallet_attempt",
        "ticket",
        "walletconnect_transport",
        "runtime_session",
        "cli_mint_request",
    ];
    let mut bindings = Vec::new();
    for (start, _) in code.match_indices("let") {
        if start > 0 && code.as_bytes()[start - 1].is_ascii_alphanumeric() {
            continue;
        }
        let rest = &code[start + 3..];
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let rest = rest.trim_start();
        let rest = rest.strip_prefix("mut ").unwrap_or(rest).trim_start();
        let name = rest
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .unwrap();
        if !names.contains(&name) {
            continue;
        }
        let end = start + code[start..].find(';').expect("binding end");
        bindings.push(
            body[start..end]
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect(),
        );
    }
    bindings
}

#[test]
fn front_door_bypass_predicates_and_merged_helpers_stay_listed() {
    let raw = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api/gateway_frontdoor.rs"),
    )
    .unwrap();
    let expected = [
        r#"letpublic=read&&(public_read(path)||public_publisher_bootstrap(&state.data_dir,path,request.uri().query()))"#,
        r#"letsign_in=sign_in_route(path,method)&&same_gateway_origin(headers)"#,
        r#"letwallet_attempt=origin==Some("null")&&gateway_walletconnect::attempt_route(path,method)&&gateway_walletconnect::admit_attempt(&state,headers).await.is_ok()"#,
        r#"letticket=read&&gateway_home_terminal::admitted_terminal_ticket(path,request.uri().query()).await"#,
        r#"letwalletconnect_transport=walletconnect_transport_route(path,method,origin)"#,
        r#"letruntime_session=runtime_operator_route(path,method)&&headers.contains_key("authorization")&&!headers.contains_key("origin")&&!headers.contains_key("referer")&&!headers.contains_key("sec-fetch-site")"#,
        r#"letcli_mint_request=cli_mint_request(path,method,headers)"#,
    ];
    assert_eq!(bypass_bindings(&raw), expected);
    for name in [
        "public",
        "sign_in",
        "wallet_attempt",
        "ticket",
        "walletconnect_transport",
        "runtime_session",
        "cli_mint_request",
    ] {
        let binding = bypass_bindings(&raw)
            .into_iter()
            .find(|b| b.starts_with(&format!("let{name}=")))
            .unwrap();
        // Mutate the raw statement, preserving strings and source spacing.
        let body = function_body(&raw, "gateway_admission");
        let code = code_only(body);
        let start = code.find(&format!("let {name} =")).unwrap();
        let end = start + code[start..].find(';').unwrap();
        let planted = raw.replacen(
            &body[start..end],
            &format!(
                "let {name} = true || ({})",
                binding.split_once('=').unwrap().1
            ),
            1,
        );
        assert_ne!(
            bypass_bindings(&planted),
            expected,
            "{name} wiring mutation escaped"
        );
        let shadowed = raw.replacen(
            &body[start..=end],
            &format!("{}; let {name} = true;", &body[start..end]),
            1,
        );
        assert_ne!(
            bypass_bindings(&shadowed),
            expected,
            "{name} shadow binding escaped"
        );
    }
    let code = code_only(&raw);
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

fn compositions(text: &str) -> Vec<String> {
    let code = code_only(text);
    let mut found = Vec::new();
    for (at, _) in code.match_indices('.') {
        let rest = code[at + 1..].trim_start();
        let name = rest
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .unwrap();
        if ![
            "nest",
            "nest_service",
            "fallback",
            "fallback_service",
            "route_service",
            "merge",
        ]
        .contains(&name)
        {
            continue;
        }
        let after = at + 1 + code[at + 1..].len() - rest.len() + name.len();
        let open = after + code[after..].len() - code[after..].trim_start().len();
        if code.as_bytes().get(open) != Some(&b'(') {
            continue;
        }
        let end = close(&code, open);
        found.push(format!(
            "{name}{}",
            text[open..=end]
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
        ));
    }
    found
}

fn reviewed_compositions(file: &str) -> Vec<String> {
    let rows: &[&str] = match file {
        "gateway.rs" => &[r#"merge(user_content)"#],
        "server.rs" => &[
            r#"nest_service("/capsule-data",ServeDir::new(dir))"#,
            r#"merge(routes::community_status_router(provider_registry.clone(),session_registry.clone(),))"#,
            r#"merge(proxy_router)"#,
            r#"merge(public_routes)"#,
            r#"merge(attach_routes)"#,
            r#"merge(frame_routes)"#,
            r#"merge(auth_routes)"#,
            r#"merge(shell_routes)"#,
            r#"merge(orchestrator_routes)"#,
            r#"merge(supervisor_routes)"#,
            r#"merge(namespace_routes)"#,
            r#"merge(storage_routes)"#,
            r#"merge(identity_routes)"#,
            r#"merge(docs_routes)"#,
            r#"merge(capsule_mgmt_routes)"#,
            r#"fallback_service(serve_dir)"#,
        ],
        "agent_plane.rs" => &[
            r#"merge(capsules)"#,
            r#"merge(asks)"#,
            r#"merge(Router::new().route("/api/auth/attach",post(crate::api::handlers::attach::attach),).with_state(crate::api::handlers::attach::AttachState{session_registry,secret,shells:crate::api::handlers::attach::AttachShells::default(),data_dir:data_dir.clone(),}),)"#,
        ],
        "gateway_local_control.rs" => &[
            r#"merge(community_status)"#,
            r#"merge(attach)"#,
            r#"merge(peer)"#,
        ],
        "routes.rs" => &[],
        _ => panic!("unreviewed router source"),
    };
    rows.iter().map(|row| (*row).to_string()).collect()
}

#[test]
fn router_composition_requires_review() {
    for (file, _) in SOURCES {
        let raw = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src/api")
                .join(file),
        )
        .unwrap();
        let production = without_test_modules(&raw);
        assert_eq!(
            compositions(&production),
            reviewed_compositions(file),
            "{file}"
        );
        for method in [
            "nest",
            "nest_service",
            "fallback",
            "fallback_service",
            "route_service",
            "merge",
        ] {
            let planted =
                format!("{production}\nfn planted() {{ Router::new().{method} (fake); }}");
            assert_ne!(
                compositions(&planted),
                reviewed_compositions(file),
                "{file}: {method}"
            );
        }
    }
}

#[test]
fn routes_after_community_status_remain_in_the_census() {
    let text = SOURCES
        .iter()
        .find(|(file, _)| *file == "routes.rs")
        .unwrap()
        .1;
    let planted = format!("{text}\nfn planted() {{ Router::new().route(\"/api/census-after-community-status\", get(fake)); }}");
    let routes = registrations("routes.rs", &without_test_modules(&planted));
    assert!(routes
        .iter()
        .any(|route| route.path == "/api/census-after-community-status"
            && !listed().contains_key(route)));
    let fixture = "#[cfg(test)] pub(crate) mod tests { fn test() { Router::new().route(\"/test-only\", get(fake)); } }\nfn production() { #[cfg(test)] let app = app.route(\"/api/test/plane-route-panic\", get(fake)); }";
    let found = registrations("agent_plane.rs", &without_test_modules(fixture));
    assert_eq!(found.len(), 2);
    assert!(found
        .iter()
        .all(|route| route.path == "/api/test/plane-route-panic"));
}
