#[path = "line_help.rs"]
mod line_help;
#[cfg(test)]
use line_help::{cli_page_header, dashboard_command_hint_lines, help_lines};
use line_help::{
    print_cli_contract, print_cli_help_topic, print_cli_page_header, print_cli_terminal_contract,
    print_line_help, render_line_dashboard,
};

fn cli_invoke_intent(input: &str, snapshot: &HomeSnapshot) -> Option<Result<HomeInvokeIntent>> {
    let mut parts = input.split_whitespace();
    let raw_name = parts.next()?;
    if normalize_contract_command(raw_name) != "invoke" {
        return None;
    }
    let arg = parts.collect::<Vec<_>>().join(" ");
    if arg.trim().is_empty() || arg.trim() == "list" || arg.trim().starts_with("list ") {
        return None;
    }
    Some(resolve_cli_invoke_intent(&arg, snapshot))
}

fn resolve_cli_invoke_intent(arg: &str, snapshot: &HomeSnapshot) -> Result<HomeInvokeIntent> {
    let raw = arg.trim();
    let Some((capsule_input, rest)) = raw.split_once(char::is_whitespace) else {
        anyhow::bail!("usage: invoke <capsule> <method> [json|target]");
    };
    let rest = rest.trim();
    if rest.is_empty() {
        anyhow::bail!("usage: invoke <capsule> <method> [json|target]");
    }
    let (method_input, input) = match rest.split_once(char::is_whitespace) {
        Some((method, input)) => (method, input.trim()),
        None => (rest, ""),
    };
    let capsule = find_capsule_fact(snapshot, capsule_input)
        .ok_or_else(|| anyhow!("capsule not found: {capsule_input}"))?;
    let capsule_name = json_text(capsule, "name");
    let (interface_id, entry, method) = resolve_cli_method(snapshot, capsule_name, method_input)?;
    if let Some(reason) = cli_method_block_reason(entry, method) {
        anyhow::bail!("blocked: {reason}");
    }
    let resource = json_text(method, "resource");
    if resource.is_empty() {
        anyhow::bail!("blocked: executable method is missing its Runtime resource binding");
    }
    Ok(HomeInvokeIntent {
        capsule: capsule_name.to_string(),
        interface_id: interface_id.to_string(),
        method: json_text(method, "id").to_string(),
        resource: resource.to_string(),
        input: parse_cli_invoke_input(input, method)?,
    })
}

fn resolve_cli_method<'a>(
    snapshot: &'a HomeSnapshot,
    capsule_name: &str,
    method_input: &str,
) -> Result<(&'a str, &'a serde_json::Value, &'a serde_json::Value)> {
    let method_query = normalize_lookup(method_input);
    if method_query.is_empty() {
        anyhow::bail!("usage: invoke <capsule> <method> [json|target]");
    }
    let mut matches = Vec::new();
    for entry in cli_interface_entries_for(snapshot, Some(capsule_name)) {
        let descriptor = interface_descriptor(entry);
        let interface_id = json_text(descriptor, "id");
        if let Some(methods) = descriptor.get("methods").and_then(|value| value.as_array()) {
            for method in methods {
                if normalize_lookup(json_text(method, "id")) == method_query {
                    matches.push((interface_id, entry, method));
                }
            }
        }
    }
    match matches.len() {
        1 => Ok(matches[0]),
        0 => anyhow::bail!("method not found: {method_input}"),
        _ => anyhow::bail!("ambiguous method: {method_input}"),
    }
}

fn cli_method_block_reason(
    entry: &serde_json::Value,
    method: &serde_json::Value,
) -> Option<String> {
    let method_id = json_text(method, "id");
    let Some(binding) = interface_method_binding(entry, method_id) else {
        return Some(say!("terminal.runtime_did_not_report_an_invocation_binding").to_string());
    };
    if binding.get("executable").and_then(|value| value.as_bool()) != Some(true) {
        return Some(
            binding
                .get("reason")
                .and_then(|value| value.as_str())
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(say!("terminal.runtime_did_not_mark_this_method_executable"))
                .to_string(),
        );
    }
    let approval = json_text(method, "approval");
    let approval = if approval.is_empty() {
        json_text(method, "approval_mode")
    } else {
        approval
    };
    let risk = json_text(method, "risk");
    let risk = if risk.is_empty() {
        json_text(method, "risk_level")
    } else {
        risk
    };
    if approval == "user" {
        return Some("user approval is required before invocation".to_string());
    }
    if ["payment", "rights", "actuator", "privileged"].contains(&risk) {
        return Some(format!(
            say!("terminal.risk_risk_requires_explicit_user_approval"),
            risk = risk
        ));
    }
    None
}

fn interface_method_binding<'a>(
    entry: &'a serde_json::Value,
    method_id: &str,
) -> Option<&'a serde_json::Value> {
    entry
        .get("bindings")
        .and_then(|bindings| bindings.as_array())?
        .iter()
        .find(|binding| json_text(binding, "method") == method_id)
}

fn parse_cli_invoke_input(input: &str, method: &serde_json::Value) -> Result<serde_json::Value> {
    let raw = input.trim();
    if raw.is_empty() {
        return Ok(serde_json::json!({}));
    }
    if raw.starts_with('{') || raw.starts_with('[') {
        return serde_json::from_str(raw).map_err(Into::into);
    }
    if json_text(method, "operation") == "launch"
        && matches!(
            json_text(method, "resource"),
            "localhost://capsules/*" | "elastos://capsules/*"
        )
    {
        return Ok(serde_json::json!({ "target": raw }));
    }
    anyhow::bail!("enter this action's input as JSON")
}

fn handle_shared_line_command(input: &str, snapshot: &HomeSnapshot) -> Result<bool> {
    let mut parts = input.split_whitespace();
    let Some(raw_name) = parts.next() else {
        return Ok(false);
    };
    let arg = parts.collect::<Vec<_>>().join(" ");
    let name = normalize_contract_command(raw_name);
    match name.as_str() {
        "home" => {
            render_line_dashboard(snapshot)?;
        }
        "apps" => {
            print_cli_section(
                snapshot,
                say!("terminal.apps"),
                &apps_summary_lines(snapshot),
            );
        }
        "inbox" => {
            print_cli_inbox(snapshot);
        }
        "people" | "exits" if !has_people(snapshot) => println!("{NO_PEOPLE_TEXT}"),
        "people" => print_cli_people(snapshot),
        "wallet" => print_cli_wallet(snapshot),
        "exits" => {
            print_cli_exits(snapshot);
        }
        "system" => {
            print_cli_system(snapshot, &arg);
        }
        "invoke" => {
            print_cli_invokable(snapshot, &arg);
        }
        "debug" => {
            print_cli_debug(snapshot, &arg);
        }
        "help" => {
            print_cli_help_topic(&arg, snapshot);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn people_line_action(input: &str, snapshot: &HomeSnapshot) -> Result<Option<String>> {
    let mut parts = input.split_whitespace();
    let Some(raw_name) = parts.next() else {
        return Ok(None);
    };
    if normalize_contract_command(raw_name) != "people" {
        return Ok(None);
    }

    let args = parts.collect::<Vec<_>>();
    if args.is_empty() {
        return Ok(None);
    }

    let action_id = match normalize_lookup(args[0]).as_str() {
        "remove" | "delete" => {
            let Some(contact_ref) = line_arg_tail(&args, 1) else {
                anyhow::bail!("usage: people remove <contact-id>");
            };
            let contact_id =
                people_contact_id_for_reference(snapshot, &contact_ref).unwrap_or(contact_ref);
            format!("people-remove-contact:{contact_id}")
        }
        "message" | "chat" => {
            let Some(contact_ref) = line_arg_tail(&args, 1) else {
                anyhow::bail!("usage: people message <contact-id>");
            };
            let contact_id =
                people_contact_id_for_reference(snapshot, &contact_ref).unwrap_or(contact_ref);
            format!("people-message:{contact_id}")
        }
        _ => return Ok(None),
    };

    people_actions(snapshot)
        .into_iter()
        .find(|action| action.id == action_id && action.ready)
        .map(|action| action.id)
        .ok_or_else(|| {
            anyhow!(
                say!("terminal.people_action_is_not_available_in_the_current"),
                action_id = action_id
            )
        })
        .map(Some)
}

fn line_arg_tail(args: &[&str], start: usize) -> Option<String> {
    let value = args.get(start..)?.join(" ");
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn system_line_action(input: &str, snapshot: &HomeSnapshot) -> Result<Option<String>> {
    let mut parts = input.split_whitespace();
    let Some(raw_name) = parts.next() else {
        return Ok(None);
    };
    let command = normalize_contract_command(raw_name);
    if command == "signout" {
        if parts.next().is_some() {
            anyhow::bail!("usage: signout");
        }
        let action = sign_out_action(snapshot);
        if !action.ready {
            anyhow::bail!(
                "{}",
                action
                    .reason
                    .unwrap_or_else(|| "sign out unavailable".to_string())
            );
        }
        return Ok(Some(action.id));
    }
    if command != "system" {
        return Ok(None);
    }

    let Some(raw_topic) = parts.next() else {
        return Ok(None);
    };
    if normalize_system_topic(raw_topic) != "shell" {
        return Ok(None);
    }

    let Some(raw_target) = parts.next() else {
        return Ok(None);
    };
    if parts.next().is_some() {
        anyhow::bail!("usage: system shell home-desk");
    }

    if !matches!(
        normalize_lookup(raw_target).as_str(),
        "home-desk" | "gui" | "desktop" | "home" | "home-gui"
    ) {
        anyhow::bail!("unsupported shell target `{raw_target}`; use `system shell home-desk`");
    }
    let action = shell_switch_home_gui_action(snapshot);
    if !action.ready {
        anyhow::bail!(
            "{}",
            action
                .reason
                .unwrap_or_else(|| "shell switch unavailable".to_string())
        );
    }
    Ok(Some(action.id))
}

#[test]
fn desktop_commands_and_browser_quit_use_the_same_desktop() {
    let mut snapshot: HomeSnapshot = serde_json::from_value(serde_json::json!({
        "version": "test", "user": "Ada", "runtime": {"running": true},
        "roots": [], "actions": [], "session": {"mode": "browser_pty"},
        "active_shell": {"active": "home-cli", "candidates": [
            {"name": "home-desk", "launchable": true}
        ]}
    }))
    .unwrap();
    for command in [
        "system shell home-gui",
        "system shell home-desk",
        "settings shell gui",
        "system shell desktop",
        "system shell home",
    ] {
        assert_eq!(
            system_line_action(command, &snapshot).unwrap().as_deref(),
            Some("shell-switch:home-desk"),
            "{command}"
        );
    }
    assert_eq!(quit_action(&snapshot), "shell-switch:home-desk");
    snapshot.active_shell.active = Some("home-desk".into());
    assert!(system_line_action("system shell home-gui", &snapshot).is_err());
    snapshot.active_shell.active = Some("home-cli".into());
    snapshot.active_shell.candidates[0].launchable = false;
    assert!(system_line_action("system shell home-gui", &snapshot).is_err());
}

fn print_cli_system(snapshot: &HomeSnapshot, arg: &str) {
    let mut parts = arg.split_whitespace();
    let topic = parts.next().map(normalize_system_topic).unwrap_or_default();
    match topic.as_str() {
        "" => print_cli_system_section(
            snapshot,
            say!("terminal.system"),
            &system_settings_lines(snapshot),
        ),
        "shell" => print_cli_system_section(
            snapshot,
            say!("terminal.system_shell"),
            &system_shell_lines(snapshot),
        ),
        "updates" => print_cli_system_section(
            snapshot,
            say!("terminal.updates"),
            &system_update_lines(snapshot),
        ),
        "identity" => print_cli_system_section(
            snapshot,
            say!("terminal.profile"),
            &system_identity_lines(snapshot),
        ),
        "diagnostics" => print_cli_system_section(
            snapshot,
            say!("terminal.diagnostics"),
            &system_diagnostics_lines(snapshot),
        ),
        _ => {
            print_cli_system_header(snapshot, say!("terminal.system"));
            tell!("terminal.unknown_system_topic_arg", arg = arg);
            tell!("terminal.try_system_shell_updates_profile_diagnostics");
        }
    }
}

fn normalize_system_topic(input: &str) -> String {
    match normalize_lookup(input).as_str() {
        "shells" | "active-shell" | "home-shell" => "shell".to_string(),
        "source" | "sources" | "trusted-source" | "seed" => "updates".to_string(),
        "update" | "updates" | "upgrade" | "release" => "updates".to_string(),
        "id" | "identity" | "profile" => "identity".to_string(),
        "diag" | "diagnostic" | "diagnostics" | "health" => "diagnostics".to_string(),
        other => other.to_string(),
    }
}

fn print_cli_debug(snapshot: &HomeSnapshot, arg: &str) {
    let mut parts = arg.split_whitespace();
    let Some(raw_name) = parts.next() else {
        print_cli_debug_help(snapshot);
        return;
    };
    let rest = parts.collect::<Vec<_>>().join(" ");
    match normalize_debug_command(raw_name).as_str() {
        "capsules" => print_cli_capsules(snapshot),
        "inspect" => print_cli_inspect(snapshot, &rest),
        "affordances" => print_cli_affordances(snapshot, &rest),
        "gates" => print_cli_gates(snapshot, &rest),
        "audit" => print_cli_audit(snapshot, &rest),
        "people" => {
            print_cli_section(
                snapshot,
                say!("terminal.debug_people"),
                &people_debug_lines(snapshot),
            );
            print_cli_contacts(snapshot);
        }
        "spaces" => print_cli_spaces(snapshot, raw_name, &rest),
        "browser" => print_cli_browser(snapshot),
        "contract" => print_cli_contract(snapshot),
        "terminal" => print_cli_terminal_contract(snapshot),
        _ => {
            tell!("terminal.unknown_debug_topic_raw_name", raw_name = raw_name);
            print_cli_debug_help(snapshot);
        }
    }
}

fn print_cli_debug_help(snapshot: &HomeSnapshot) {
    print_cli_page_header(snapshot, say!("terminal.debug"));
    tell!("terminal.developer_facts_are_hidden_from_the_default");
    tell!(
        "terminal.affordance_and_gate_descriptor_authority_copy",
        DESCRIPTOR_AUTHORITY_COPY = DESCRIPTOR_AUTHORITY_COPY
    );
    println!();
    tell!("terminal.debug_topics");
    tell!("terminal.debug_capsules_installed_capsule_catalog");
    tell!("terminal.debug_inspect_catalog_projection_for_one");
    tell!("terminal.debug_affordances_capsule_declared_capability");
    tell!("terminal.debug_gates_capsule_declared_gate_descriptors");
    tell!("terminal.debug_audit_provenance_and_trust_facts");
    tell!("terminal.debug_people_people_internals_room_and");
    tell!("terminal.debug_spaces_root_root_and_webspace");
    tell!("terminal.debug_browser_browser_target_and_exit_facts");
    tell!("terminal.debug_terminal_runtime_pty_terminal_contract");
    tell!("terminal.debug_contract_shared_capsule_interface_model");
}

fn normalize_debug_command(input: &str) -> String {
    match normalize_lookup(input).as_str() {
        "caps" | "catalog" => "capsules".to_string(),
        "affordance" | "interface" | "interfaces" | "ifaces" => "affordances".to_string(),
        "gate" => "gates".to_string(),
        "trust" | "provenance" => "audit".to_string(),
        "roots" | "places" | "public" | "local" | "webspaces" => "spaces".to_string(),
        "shortcuts" | "keys" => "terminal".to_string(),
        "model" | "interface-contract" => "contract".to_string(),
        other => other.to_string(),
    }
}

fn catalog_capsules(snapshot: &HomeSnapshot) -> &[serde_json::Value] {
    snapshot
        .capsule_catalog
        .as_ref()
        .and_then(|catalog| catalog.get("capsules"))
        .and_then(|capsules| capsules.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn interface_registry_entries(snapshot: &HomeSnapshot) -> &[serde_json::Value] {
    snapshot
        .capsule_interfaces
        .as_ref()
        .and_then(|registry| registry.get("interfaces"))
        .and_then(|interfaces| interfaces.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn json_text<'a>(value: &'a serde_json::Value, key: &str) -> &'a str {
    value.get(key).and_then(|item| item.as_str()).unwrap_or("")
}

fn json_bool(value: &serde_json::Value, key: &str) -> bool {
    value
        .get(key)
        .and_then(|item| item.as_bool())
        .unwrap_or(false)
}

fn json_array_len(value: &serde_json::Value, key: &str) -> usize {
    value
        .get(key)
        .and_then(|item| item.as_array())
        .map(Vec::len)
        .unwrap_or_default()
}

fn accepted_content_titles(capsule: &serde_json::Value) -> Vec<String> {
    capsule
        .get("accepted_content")
        .and_then(|items| items.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let title = json_text(item, "title");
                    (!title.is_empty()).then(|| title.to_string())
                })
                .collect()
        })
        .unwrap_or_default()
}

fn accepted_content_for_viewer(snapshot: &HomeSnapshot, viewer: &str) -> Vec<String> {
    let mut labels = find_capsule_fact(snapshot, viewer)
        .map(accepted_content_titles)
        .unwrap_or_default();
    let mut extensions = BTreeSet::new();
    for entry in cli_interface_entries_for(snapshot, Some(viewer)) {
        let descriptor = interface_descriptor(entry);
        for method in descriptor
            .get("methods")
            .and_then(|value| value.as_array())
            .into_iter()
            .flatten()
        {
            for accepted in method
                .get("input_schema")
                .and_then(|schema| schema.get("accepts"))
                .and_then(|value| value.as_array())
                .into_iter()
                .flatten()
            {
                if json_text(accepted, "mode") == "unsupported_family_diagnostic" {
                    continue;
                }
                for extension in accepted
                    .get("extensions")
                    .and_then(|value| value.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|value| value.as_str())
                    .filter(|value| !value.trim().is_empty())
                {
                    extensions.insert(extension.to_string());
                }
            }
        }
    }
    if !extensions.is_empty() {
        labels.push(format!(
            say!("terminal.extensions_files"),
            extensions = extensions.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    labels
}

fn capsule_requirement_titles(snapshot: &HomeSnapshot, capsule: &serde_json::Value) -> Vec<String> {
    capsule
        .get("requires")
        .and_then(|value| value.as_array())
        .into_iter()
        .flatten()
        .filter_map(|requirement| requirement.get("name").and_then(|value| value.as_str()))
        .map(|name| {
            find_capsule_fact(snapshot, name)
                .map(|capsule| json_text(capsule, "title"))
                .filter(|title| !title.is_empty())
                .unwrap_or(name)
                .to_string()
        })
        .collect()
}

fn capsule_executable_action_labels(snapshot: &HomeSnapshot, capsule_name: &str) -> Vec<String> {
    let mut labels = Vec::new();
    for entry in cli_interface_entries_for(snapshot, Some(capsule_name)) {
        let descriptor = interface_descriptor(entry);
        let methods = descriptor
            .get("methods")
            .and_then(|value| value.as_array())
            .into_iter()
            .flatten()
            .map(|method| (json_text(method, "id"), method))
            .collect::<BTreeMap<_, _>>();
        for binding in entry
            .get("bindings")
            .and_then(|value| value.as_array())
            .into_iter()
            .flatten()
            .filter(|binding| json_bool(binding, "executable"))
        {
            let method_id = json_text(binding, "method");
            if method_id == "capsule.open" {
                continue;
            }
            if let Some(method) = methods.get(method_id) {
                let description = json_text(method, "description").trim_end_matches('.');
                if !description.is_empty() {
                    labels.push(description.to_string());
                }
            }
        }
    }
    labels.sort();
    labels.dedup();
    labels
}

fn projection_surface_state(capsule: &serde_json::Value, surface: &str) -> String {
    capsule
        .get("projection")
        .and_then(|projection| projection.get(surface))
        .and_then(|surface| surface.get("state"))
        .and_then(|state| state.as_str())
        .unwrap_or("unknown")
        .to_string()
}

fn projection_surface_note(capsule: &serde_json::Value, surface: &str) -> String {
    capsule
        .get("projection")
        .and_then(|projection| projection.get(surface))
        .and_then(|surface| surface.get("note"))
        .and_then(|note| note.as_str())
        .unwrap_or("")
        .to_string()
}

fn capsule_matches(capsule: &serde_json::Value, query: &str) -> bool {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return false;
    }
    [
        json_text(capsule, "name"),
        json_text(capsule, "title"),
        json_text(capsule, "launch_target"),
    ]
    .iter()
    .any(|value| value.to_lowercase() == needle)
}

fn find_capsule_fact<'a>(snapshot: &'a HomeSnapshot, query: &str) -> Option<&'a serde_json::Value> {
    catalog_capsules(snapshot)
        .iter()
        .find(|capsule| capsule_matches(capsule, query))
}

fn require_capsule_arg<'a>(arg: &'a str, command: &str) -> Option<&'a str> {
    let query = arg.trim();
    if query.is_empty() {
        println!();
        tell!("terminal.usage_command", command = command);
        return None;
    }
    Some(query)
}

fn print_cli_capsules(snapshot: &HomeSnapshot) {
    print_cli_page_header(snapshot, say!("terminal.capsules"));
    tell!("terminal.capsules");
    let capsules = catalog_capsules(snapshot);
    if capsules.is_empty() {
        tell!("terminal.capsule_catalog_facts_are_not_available_in");
        return;
    }
    if let Some(counts) = snapshot
        .capsule_catalog
        .as_ref()
        .and_then(|catalog| catalog.get("counts"))
    {
        tell!(
            "terminal.total_total_installed_installed_launchable",
            total = counts
                .get("total")
                .and_then(|value| value.as_u64())
                .unwrap_or(0),
            installed = counts
                .get("installed")
                .and_then(|value| value.as_u64())
                .unwrap_or(0),
            launchable = counts
                .get("launchable")
                .and_then(|value| value.as_u64())
                .unwrap_or(0),
            interfaces = counts
                .get("interfaces")
                .and_then(|value| value.as_u64())
                .unwrap_or(0),
            methods = counts
                .get("methods")
                .and_then(|value| value.as_u64())
                .unwrap_or(0)
        );
    }
    for capsule in capsules.iter().take(18) {
        tell!(
            "terminal.capsule_capsule_2_cli_capsule_3_gates_capsule",
            capsule = format_args!("{:<24}", json_text(capsule, "name")),
            capsule_2 = format_args!("{:<9}", json_text(capsule, "role")),
            capsule_3 = projection_surface_state(capsule, "cli"),
            capsule_4 = projection_surface_state(capsule, "gates"),
            capsule_5 = if json_bool(capsule, "launchable") {
                told!("terminal.launchable")
            } else {
                told!("terminal.facts")
            }
        );
    }
    if capsules.len() > 18 {
        tell!("terminal.capsules_more", capsules = capsules.len() - 18);
    }
}

fn print_cli_inspect(snapshot: &HomeSnapshot, arg: &str) {
    print_cli_page_header(snapshot, say!("terminal.inspect"));
    let Some(query) = require_capsule_arg(arg, "inspect") else {
        return;
    };
    let Some(capsule) = find_capsule_fact(snapshot, query) else {
        tell!("terminal.inspect_capsule_not_found_query", query = query);
        return;
    };
    tell!(
        "terminal.capsule_capsule",
        capsule = json_text(capsule, "name")
    );
    tell!(
        "terminal.title_capsule",
        capsule = json_text(capsule, "title")
    );
    tell!(
        "terminal.role_type_capsule_capsule_2",
        capsule = json_text(capsule, "role"),
        capsule_2 = json_text(capsule, "type")
    );
    tell!(
        "terminal.state_capsule",
        capsule = json_text(capsule, "state")
    );
    tell!(
        "terminal.trust_capsule",
        capsule = json_text(capsule, "trust_state")
    );
    if !json_text(capsule, "route").is_empty() {
        tell!(
            "terminal.route_capsule",
            capsule = json_text(capsule, "route")
        );
    }
    if !json_text(capsule, "provides").is_empty() {
        tell!(
            "terminal.provides_capsule",
            capsule = json_text(capsule, "provides")
        );
    }
    let requirements = capsule_requirement_titles(snapshot, capsule);
    if !requirements.is_empty() {
        tell!(
            "terminal.needs_requirements",
            requirements = requirements.join(", ")
        );
    }
    if !json_text(capsule, "viewer").is_empty() {
        let viewer_title = json_text(capsule, "viewer_title");
        let viewer = json_text(capsule, "viewer");
        tell!(
            "terminal.opens_with_viewer_title",
            viewer_title = if viewer_title.is_empty() {
                viewer
            } else {
                viewer_title
            }
        );
    }
    let accepted_content = accepted_content_for_viewer(snapshot, json_text(capsule, "name"));
    if !accepted_content.is_empty() {
        tell!(
            "terminal.accepts_accepted_content",
            accepted_content = accepted_content.join(", ")
        );
    }
    let available = capsule_executable_action_labels(snapshot, json_text(capsule, "name"));
    if !available.is_empty() {
        tell!(
            "terminal.available_available",
            available = available.join(", ")
        );
    }
    for surface in [
        "web",
        "cli",
        "facts",
        "affordances",
        "gates",
        "audit_mirror",
        "carrier",
    ] {
        println!(
            "  {:<12} {}",
            surface,
            projection_surface_state(capsule, surface)
        );
    }
}

fn cli_interface_entries_for<'a>(
    snapshot: &'a HomeSnapshot,
    capsule_name: Option<&str>,
) -> Vec<&'a serde_json::Value> {
    let entries = interface_registry_entries(snapshot);
    if entries.is_empty() {
        return Vec::new();
    }
    entries
        .iter()
        .filter(|entry| {
            capsule_name
                .map(|name| json_text(entry, "capsule") == name)
                .unwrap_or(true)
        })
        .collect()
}

fn interface_descriptor(entry: &serde_json::Value) -> &serde_json::Value {
    entry.get("interface").unwrap_or(entry)
}

fn method_binding_label(entry: &serde_json::Value, method: &serde_json::Value) -> String {
    let Some(binding) = interface_method_binding(entry, json_text(method, "id")) else {
        return "not executable".to_string();
    };
    if binding.get("executable").and_then(|value| value.as_bool()) == Some(true) {
        return "invoke".to_string();
    }
    json_text(binding, "state").replace('-', " ")
}

fn print_cli_invokable(snapshot: &HomeSnapshot, arg: &str) {
    let query = arg.trim().strip_prefix("list").unwrap_or(arg.trim()).trim();
    let capsule_name = if query.is_empty() {
        None
    } else {
        match find_capsule_fact(snapshot, query) {
            Some(capsule) => Some(json_text(capsule, "name")),
            None => {
                tell!("terminal.invoke_capsule_not_found_query", query = query);
                return;
            }
        }
    };
    tell!("terminal.invokable_methods");
    let methods = cli_invokable_methods(snapshot, capsule_name);
    for (capsule, interface, method) in &methods {
        tell!(
            "terminal.invoke_capsule_method_interface",
            capsule = capsule,
            method = method,
            interface = interface
        );
    }
    if methods.is_empty() {
        tell!("terminal.no_methods_are_executable_through_generic");
    }
}

fn cli_invokable_methods<'a>(
    snapshot: &'a HomeSnapshot,
    capsule_name: Option<&str>,
) -> Vec<(&'a str, &'a str, &'a str)> {
    let mut methods = Vec::new();
    for entry in cli_interface_entries_for(snapshot, capsule_name) {
        let descriptor = interface_descriptor(entry);
        let interface_id = json_text(descriptor, "id");
        let Some(declared) = descriptor.get("methods").and_then(|value| value.as_array()) else {
            continue;
        };
        for method in declared {
            if interface_method_binding(entry, json_text(method, "id"))
                .and_then(|binding| binding.get("executable"))
                .and_then(|value| value.as_bool())
                == Some(true)
            {
                methods.push((
                    json_text(entry, "capsule"),
                    interface_id,
                    json_text(method, "id"),
                ));
            }
        }
    }
    methods
}

fn print_cli_affordances(snapshot: &HomeSnapshot, arg: &str) {
    print_cli_page_header(snapshot, say!("terminal.affordances"));
    let capsule = if arg.trim().is_empty() {
        None
    } else {
        match find_capsule_fact(snapshot, arg.trim()) {
            Some(capsule) => Some(capsule),
            None => {
                tell!(
                    "terminal.affordances_capsule_not_found_arg",
                    arg = arg.trim()
                );
                return;
            }
        }
    };
    let capsule_name = capsule.map(|capsule| json_text(capsule, "name"));
    let entries = cli_interface_entries_for(snapshot, capsule_name);
    tell!("terminal.affordances");
    println!("  {DESCRIPTOR_AUTHORITY_COPY}.");
    if entries.is_empty() {
        tell!("terminal.no_declared_affordances_in_this_snapshot");
        return;
    }
    for entry in entries.iter().take(16) {
        let descriptor = interface_descriptor(entry);
        println!(
            "  {} :: {}",
            json_text(entry, "capsule"),
            json_text(descriptor, "id")
        );
        if let Some(methods) = descriptor.get("methods").and_then(|value| value.as_array()) {
            for method in methods.iter().take(8) {
                tell!(
                    "terminal.method_method_2_risk_method_3_approval_method",
                    method = format_args!("{:<24}", json_text(method, "id")),
                    method_2 = format_args!("{:<20}", method_binding_label(entry, method)),
                    method_3 = json_text(method, "risk"),
                    method_4 = json_text(method, "approval")
                );
            }
        }
    }
    if entries.len() > 16 {
        tell!(
            "terminal.entries_more_interfaces",
            entries = entries.len() - 16
        );
    }
}

fn print_cli_gates(snapshot: &HomeSnapshot, arg: &str) {
    print_cli_page_header(snapshot, say!("terminal.gates"));
    let query = arg.trim();
    if query.is_empty() {
        let entries = cli_interface_entries_for(snapshot, None);
        tell!("terminal.gates");
        println!("  {DESCRIPTOR_AUTHORITY_COPY}.");
        if entries.is_empty() {
            tell!("terminal.no_declared_method_gates_in_this_snapshot");
            return;
        }
        for entry in entries.iter().take(16) {
            print_cli_gate_entry(entry, 8);
        }
        if entries.len() > 16 {
            tell!(
                "terminal.entries_more_interfaces",
                entries = entries.len() - 16
            );
        }
        return;
    }
    let Some(capsule) = find_capsule_fact(snapshot, query) else {
        tell!("terminal.gates_capsule_not_found_query", query = query);
        return;
    };
    let capsule_name = json_text(capsule, "name");
    tell!("terminal.gates_capsule_name", capsule_name = capsule_name);
    println!("  {DESCRIPTOR_AUTHORITY_COPY}.");
    tell!(
        "terminal.projection_capsule",
        capsule = projection_surface_state(capsule, "gates")
    );
    let note = projection_surface_note(capsule, "gates");
    if !note.is_empty() {
        tell!("terminal.note_note", note = note);
    }
    let entries = cli_interface_entries_for(snapshot, Some(capsule_name));
    if entries.is_empty() {
        tell!("terminal.no_declared_method_gates");
        return;
    }
    for entry in entries {
        print_cli_gate_entry(entry, usize::MAX);
    }
}

fn print_cli_gate_entry(entry: &serde_json::Value, method_limit: usize) {
    let descriptor = interface_descriptor(entry);
    println!(
        "  {} :: {}",
        json_text(entry, "capsule"),
        json_text(descriptor, "id")
    );
    if let Some(methods) = descriptor.get("methods").and_then(|value| value.as_array()) {
        for method in methods.iter().take(method_limit) {
            tell!(
                "terminal.method_method_2_risk_method_3_approval_method",
                method = format_args!("{:<24}", json_text(method, "id")),
                method_2 = format_args!("{:<20}", method_binding_label(entry, method)),
                method_3 = json_text(method, "risk"),
                method_4 = json_text(method, "approval")
            );
        }
    }
}

fn print_cli_audit(snapshot: &HomeSnapshot, arg: &str) {
    print_cli_page_header(snapshot, say!("terminal.audit"));
    let Some(query) = require_capsule_arg(arg, "audit") else {
        return;
    };
    let Some(capsule) = find_capsule_fact(snapshot, query) else {
        tell!("terminal.audit_capsule_not_found_query", query = query);
        return;
    };
    tell!(
        "terminal.audit_capsule",
        capsule = json_text(capsule, "name")
    );
    tell!(
        "terminal.trust_capsule_2",
        capsule = json_text(capsule, "trust_state")
    );
    tell!(
        "terminal.signature_capsule",
        capsule = json_text(capsule, "signature_state")
    );
    tell!(
        "terminal.cid_capsule",
        capsule = json_text(capsule, "cid_state")
    );
    tell!(
        "terminal.payment_capsule",
        capsule = json_text(capsule, "payment_state")
    );
    tell!(
        "terminal.drm_capsule",
        capsule = json_text(capsule, "drm_state")
    );
    tell!(
        "terminal.source_capsule",
        capsule = json_text(capsule, "source")
    );
    tell!(
        "terminal.interfaces_capsule",
        capsule = json_array_len(capsule, "interfaces")
    );
    let note = projection_surface_note(capsule, "audit_mirror");
    if !note.is_empty() {
        tell!("terminal.mirror_note", note = note);
    }
}

fn print_cli_section(snapshot: &HomeSnapshot, title: &str, lines: &[String]) {
    print_cli_page_header(snapshot, title);
    println!("{}", words::again(title));
    if lines.is_empty() {
        tell!("terminal.none");
        return;
    }
    for line in lines {
        println!("  {}", words::again(line));
    }
}

fn cli_system_page_header(snapshot: &HomeSnapshot, title: &str) -> String {
    format!(
        "\x1B[2J\x1B[HHome CLI / {title}\nidentity {}  |  shell {}\n\n",
        identity_summary(snapshot),
        active_shell_label(snapshot)
    )
}

fn print_cli_system_header(snapshot: &HomeSnapshot, title: &str) {
    print!("{}", cli_system_page_header(snapshot, title));
}

fn print_cli_system_section(snapshot: &HomeSnapshot, title: &str, lines: &[String]) {
    print_cli_system_header(snapshot, title);
    println!("{title}");
    if lines.is_empty() {
        tell!("terminal.none");
        return;
    }
    for line in lines {
        println!("  {}", words::again(line));
    }
}

fn print_cli_spaces(snapshot: &HomeSnapshot, raw_name: &str, arg: &str) {
    let query = space_query_for_command(raw_name, arg);
    if query.is_empty() {
        print_cli_section(snapshot, say!("terminal.spaces"), &spaces_summary_lines());
        return;
    }

    let normalized = normalize_lookup(&query);
    let Some(root) = snapshot
        .roots
        .iter()
        .find(|root| normalize_lookup(&root.name) == normalized)
    else {
        print_cli_page_header(snapshot, say!("terminal.spaces"));
        tell!("terminal.spaces");
        tell!("terminal.unknown_root_query", query = query.trim());
        tell!("terminal.try_public_local_webspaces");
        return;
    };

    let title = format!(say!("terminal.spaces_name"), name = root.name);
    print_cli_section(snapshot, &title, &space_detail_lines(root, 80));
}

fn space_query_for_command(raw_name: &str, arg: &str) -> String {
    let trimmed = arg.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }

    let normalized = normalize_lookup(raw_name);
    match normalized.as_str() {
        "public" => say!("terminal.public").to_string(),
        "local" => say!("terminal.local").to_string(),
        "webspaces" => "WebSpaces".to_string(),
        _ => String::new(),
    }
}

fn print_cli_inbox(snapshot: &HomeSnapshot) {
    print_cli_page_header(snapshot, say!("terminal.inbox"));
    tell!("terminal.inbox");
    tell!(
        "terminal.attention_attention_count_waiting_unread",
        attention_count = snapshot.notifications.attention_count,
        unread_count = snapshot.notifications.unread_count
    );
    let entries = notification_entries(snapshot);
    if entries.is_empty() {
        tell!("terminal.no_inbox_entries_waiting");
        return;
    }
    for entry in entries.iter().take(8) {
        println!(
            "  - [{}{}] {}",
            entry.severity,
            if entry.read {
                ""
            } else {
                told!("terminal.new")
            },
            entry.title
        );
        if !entry.body.trim().is_empty() {
            println!("    {}", words::again(&entry.body));
        }
    }
}

fn print_cli_people(snapshot: &HomeSnapshot) {
    print_cli_page_header(snapshot, say!("terminal.people"));
    tell!("terminal.people");
    for line in people_overview_lines(snapshot, 80) {
        println!("  {}", words::again(&line));
    }
    println!();
    tell!("terminal.actions");
    let actions = people_actions(snapshot);
    if actions.is_empty() {
        tell!("terminal.no_people_actions_are_available_right_now");
    } else {
        for action in actions.iter().take(12) {
            println!(
                "  - {} [{}]",
                action.label,
                if action.ready {
                    told!("terminal.ready")
                } else {
                    told!("terminal.setup")
                }
            );
            println!("    {}", action.command);
            if let Some(reason) = action.reason.as_deref() {
                println!("    {reason}");
            }
        }
    }
}

fn print_cli_wallet(snapshot: &HomeSnapshot) {
    let wallet_available = catalog_capsules(snapshot)
        .iter()
        .any(|capsule| json_text(capsule, "name") == "wallet");
    let wallet_entries = notification_entries(snapshot)
        .iter()
        .filter(|entry| {
            [
                entry.source_app.as_str(),
                entry.kind.as_str(),
                entry.title.as_str(),
                entry.body.as_str(),
                entry
                    .action_ref
                    .as_ref()
                    .map(|action| action.app.as_str())
                    .unwrap_or(""),
            ]
            .join(" ")
            .to_lowercase()
            .contains("wallet")
                || [
                    entry.kind.as_str(),
                    entry.title.as_str(),
                    entry.body.as_str(),
                ]
                .join(" ")
                .to_lowercase()
                .contains("approval")
                || entry.body.to_lowercase().contains("sign")
        })
        .collect::<Vec<_>>();

    print_cli_page_header(snapshot, say!("terminal.wallet"));
    tell!("terminal.wallet");
    tell!(
        "terminal.status_wallet_available",
        wallet_available = if wallet_available {
            told!("terminal.available")
        } else {
            told!("terminal.not_installed")
        }
    );
    tell!(
        "terminal.requests_wallet_entries",
        wallet_entries = wallet_entries.len()
    );
    for entry in wallet_entries.iter().take(8) {
        let action = entry
            .action_ref
            .as_ref()
            .map(|action| format!(" -> {}:{}", action.app, action.action_id))
            .unwrap_or_default();
        println!("  - {}{}", entry.title, action);
    }
}

fn print_cli_exits(snapshot: &HomeSnapshot) {
    let exits = cli_service_offers(snapshot, "remote_exit");
    print_cli_page_header(snapshot, say!("terminal.browser_exits"));
    tell!("terminal.browser_exits");
    if exits.is_empty() {
        tell!("terminal.no_browser_exit_offers_visible_in_this");
        return;
    }
    for exit in exits.iter().take(12) {
        let id = first_json_text(exit, &["offer_id", "id"]);
        let name = first_json_text(exit, &["service_display_name", "display_name"]);
        let status = first_json_text(exit, &["status"]);
        let name = match (name.is_empty(), id.is_empty()) {
            (false, _) => name,
            (true, false) => id,
            (true, true) => say!("terminal.browser_exit"),
        };
        println!(
            "  {:<30} {}",
            name,
            if status.is_empty() {
                told!("terminal.available")
            } else {
                status
            }
        );
    }
    if exits.len() > 12 {
        tell!("terminal.exits_more_offers", exits = exits.len() - 12);
    }
}

fn print_cli_browser(snapshot: &HomeSnapshot) {
    let browser = find_capsule_fact(snapshot, "browser");
    let engine = cli_service_offers(snapshot, "browser_engine")
        .into_iter()
        .next();
    let exits = cli_service_offers(snapshot, "remote_exit");
    print_cli_page_header(snapshot, say!("terminal.browser"));
    tell!("terminal.browser");
    tell!(
        "terminal.target_state",
        state = browser
            .map(|capsule| json_text(capsule, "state"))
            .filter(|state| !state.is_empty())
            .unwrap_or(told!("terminal.missing"))
    );
    tell!(
        "terminal.engine_text",
        text = engine
            .map(|offer| first_json_text(offer, &["status", "display_name", "offer_id"]))
            .filter(|text| !text.is_empty())
            .unwrap_or(told!("terminal.unknown"))
    );
    tell!("terminal.exits_exits", exits = exits.len());
    for exit in exits.iter().take(8) {
        let name = first_json_text(exit, &["display_name", "offer_id"]);
        let status = first_json_text(exit, &["status"]);
        println!(
            "  - {} ({})",
            if name.is_empty() {
                told!("terminal.browser_exit")
            } else {
                name
            },
            if status.is_empty() {
                told!("terminal.unknown")
            } else {
                status
            }
        );
    }
}

fn cli_service_offers<'a>(
    snapshot: &'a HomeSnapshot,
    kind_filter: &str,
) -> Vec<&'a serde_json::Value> {
    let Some(services) = snapshot.services.as_ref() else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut offers = Vec::new();
    for key in [
        "local_offers",
        "remote_offers",
        "available_local_offers",
        "available_remote_offers",
        "service_offers",
    ] {
        if let Some(items) = services.get(key).and_then(|value| value.as_array()) {
            for offer in items {
                let kind = first_json_text(offer, &["service_kind", "kind"]);
                if !kind_filter.is_empty() && kind != kind_filter {
                    continue;
                }
                let id = first_json_text(offer, &["offer_id", "id", "service_uri"]);
                let dedupe = if id.is_empty() {
                    offer.to_string()
                } else {
                    id.to_string()
                };
                if seen.insert(dedupe) {
                    offers.push(offer);
                }
            }
        }
    }
    offers
}

fn first_json_text<'a>(value: &'a serde_json::Value, keys: &[&str]) -> &'a str {
    keys.iter()
        .find_map(|key| {
            let text = json_text(value, key);
            if text.is_empty() {
                None
            } else {
                Some(text)
            }
        })
        .unwrap_or("")
}

fn print_cli_contacts(snapshot: &HomeSnapshot) {
    if snapshot.people.contacts.is_empty() {
        tell!("terminal.contacts_no_accepted_elastos_contacts_yet");
        return;
    }
    tell!("terminal.contacts");
    for contact in snapshot.people.contacts.iter().take(8) {
        let device = contact
            .device_label
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .map(|value| format!(" on {value}"))
            .unwrap_or_default();
        println!(
            "  - {}{} - {}",
            people_contact_display_name(contact, told!("terminal.person")),
            device,
            if contact.relationship.trim().is_empty() {
                told!("terminal.connected")
            } else {
                contact.relationship.as_str()
            }
        );
    }
}
