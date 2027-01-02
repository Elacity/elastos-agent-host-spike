use super::*;

pub(super) fn render_line_dashboard(snapshot: &HomeSnapshot) -> Result<()> {
    print_cli_page_header(snapshot, say!("terminal.home"));
    tell!("terminal.a_compact_home_shell_for_working_cli_journeys");
    tell!(
        "terminal.version_runtime_version",
        version = snapshot.version
    );

    println!();
    tell!("terminal.now");
    tell!("terminal.user_user", user = snapshot.user);
    tell!("terminal.nick_snapshot", snapshot = display_name(snapshot));
    tell!(
        "terminal.identity_snapshot",
        snapshot = identity_summary(snapshot)
    );
    tell!(
        "terminal.network_snapshot",
        snapshot = network_summary(snapshot)
    );
    tell!(
        "terminal.shell_snapshot",
        snapshot = active_shell_label(snapshot)
    );
    tell!(
        "terminal.apps_cached_capsules_installed_running",
        cached_capsules = snapshot.cached_capsules.len(),
        running_capsules = snapshot.runtime.running_capsules.len()
    );

    println!();
    let quick_actions = quick_launch_action_indices(snapshot);
    if quick_actions.is_empty() {
        tell!("terminal.start_here");
        tell!("terminal.no_cli_actions_are_ready_in_this_snapshot");
    } else {
        tell!("terminal.start_here");
        for (slot, action_idx) in quick_actions.iter().enumerate() {
            let action = &snapshot.actions[*action_idx];
            println!(
                "  {}. {} [{}]",
                slot + 1,
                action_display_label(action),
                if action.ready {
                    told!("terminal.ready")
                } else {
                    told!("terminal.blocked")
                }
            );
            println!("     {}", words::again(home_action_summary(action)));
            if !action.command.trim().is_empty() {
                println!("     {}", action.command);
            }
            if let Some(reason) = &action.reason {
                tell!("terminal.setup_reason", reason = reason);
            }
        }
    }

    let alerts = alerts_lines(snapshot, 80, snapshot.notice.as_deref());
    if !alerts.is_empty() {
        println!();
        tell!("terminal.needs_attention");
        for line in alerts {
            println!("  {}", words::again(&line));
        }
    }

    println!();
    tell!("terminal.inbox");
    tell!(
        "terminal.attention_attention_count_waiting_unread",
        attention_count = snapshot.notifications.attention_count,
        unread_count = snapshot.notifications.unread_count
    );
    for entry in snapshot.notifications.entries.iter().take(3) {
        println!("  - {}", words::again(&entry.body));
    }

    println!();
    tell!("terminal.apps");
    for line in apps_summary_lines(snapshot) {
        println!("  {}", words::again(&line));
    }

    println!();
    for line in offered_help(dashboard_command_hint_lines(), snapshot) {
        println!("{}", words::again(&line));
    }

    println!();
    tell!("terminal.choose_an_action_number_r_to_refresh_q_to");
    io::stdout().flush()?;
    Ok(())
}

pub(super) fn cli_page_header(snapshot: &HomeSnapshot, title: &str) -> String {
    format!(
        "\x1B[2J\x1B[HHome CLI / {}\n{}\n\n",
        words::again(title),
        words::again(&format!(
            say!("terminal.page_header"),
            user = display_name(snapshot),
            identity = identity_summary(snapshot),
            network = network_summary(snapshot),
            shell = active_shell_label(snapshot)
        ))
    )
}

pub(super) fn print_cli_page_header(snapshot: &HomeSnapshot, title: &str) {
    print!("{}", cli_page_header(snapshot, title));
}

pub(super) fn print_line_help(snapshot: &HomeSnapshot) -> Result<()> {
    print_cli_help_topic("", snapshot);
    wait_for_enter()
}

pub(super) fn print_cli_help_topic(topic: &str, snapshot: &HomeSnapshot) {
    println!();
    for line in offered_help(help_lines(topic), snapshot) {
        println!("{}", words::again(&line));
    }
}

pub(super) fn dashboard_command_hint_lines() -> Vec<String> {
    let mut lines = vec![say!("terminal.commands").to_string()];
    append_tab_help_lines(&mut lines, HELP_TAB_COMMANDS);
    lines.push("  help advanced           Power-user command reference".to_string());
    lines.push("  help debug              Developer diagnostics reference".to_string());
    lines
}

pub(super) fn help_lines(topic: &str) -> Vec<String> {
    if let Some(lines) = help_category_lines(topic) {
        return lines;
    }

    let normalized = normalize_contract_command(topic);
    if !normalized.is_empty() {
        if let Some(command) = command_by_name(&normalized) {
            return command_help_lines(&command);
        }
    }

    first_run_help_lines()
}

fn first_run_help_lines() -> Vec<String> {
    let mut lines = vec![say!("terminal.home_cli_help").to_string()];
    append_tab_help_section(&mut lines, say!("terminal.tabs"), HELP_TAB_COMMANDS);
    append_help_section(&mut lines, say!("terminal.controls"), HELP_CONTROL_COMMANDS);
    lines.push(say!("terminal.advanced").to_string());
    lines.push("  help advanced           Power-user command reference".to_string());
    lines.push(say!("terminal.debug").to_string());
    lines.push("  help debug              Developer diagnostics reference".to_string());
    lines.push("  <number>                Launch a visible Home action".to_string());
    lines
}

fn help_category_lines(topic: &str) -> Option<Vec<String>> {
    match normalize_lookup(topic).as_str() {
        "tabs" | "core" | "basics" => {
            Some(help_section_lines(say!("terminal.tabs"), HELP_TAB_COMMANDS))
        }
        "control" | "controls" => Some(help_section_lines(
            say!("terminal.controls"),
            HELP_CONTROL_COMMANDS,
        )),
        "task" | "tasks" => Some(help_section_lines(
            say!("terminal.advanced"),
            HELP_ADVANCED_COMMANDS,
        )),
        "advanced" | "adv" => Some(help_section_lines(
            say!("terminal.advanced"),
            HELP_ADVANCED_COMMANDS,
        )),
        "debug" | "dev" => Some(help_section_lines(
            say!("terminal.debug"),
            HELP_DEBUG_COMMANDS,
        )),
        _ => None,
    }
}

fn help_section_lines(title: &str, command_ids: &[&str]) -> Vec<String> {
    let mut lines = vec![format!(say!("terminal.title_commands"), title = title)];
    append_command_help_lines(&mut lines, command_ids);
    lines
}

fn append_help_section(lines: &mut Vec<String>, title: &str, command_ids: &[&str]) {
    lines.push(title.to_string());
    append_command_help_lines(lines, command_ids);
}

fn append_tab_help_section(lines: &mut Vec<String>, title: &str, command_ids: &[&str]) {
    lines.push(title.to_string());
    append_tab_help_lines(lines, command_ids);
}

fn append_tab_help_lines(lines: &mut Vec<String>, command_ids: &[&str]) {
    for command_id in command_ids {
        if let Some(command) = command_by_name(command_id) {
            lines.push(format!(
                "  {:<24} {}",
                command.name,
                words::again(&command.summary)
            ));
        }
    }
}

fn append_command_help_lines(lines: &mut Vec<String>, command_ids: &[&str]) {
    for command_id in command_ids {
        if let Some(command) = command_by_name(command_id) {
            lines.push(format!(
                "  {:<24} {}",
                command.usage,
                words::again(&command.summary)
            ));
        }
    }
}

fn command_help_lines(command: &CommandSpec) -> Vec<String> {
    let mut lines = vec![
        command.usage.clone(),
        format!("  {}", words::again(&command.description)),
    ];
    if !command.aliases.is_empty() {
        lines.push(format!("  aliases: {}", command.aliases.join(", ")));
    }
    lines
}

fn command_by_name(name: &str) -> Option<CommandSpec> {
    command_contract()
        .commands
        .into_iter()
        .find(|command| command.name == name)
}

pub(super) fn print_cli_contract(snapshot: &HomeSnapshot) {
    print_cli_page_header(snapshot, say!("terminal.contract"));
    tell!("terminal.capsule_interface_contract");
    tell!("terminal.home_runtime_owned_facts_gates_active_shell");
    tell!("terminal.home_gui_gui_shell_surface_over_the_same_home");
    tell!("terminal.home_cli_terminal_shell_surface_over_the_same");
    tell!("terminal.entrypoint_elastos_home_runs_this_home_cli");
    tell!("terminal.facts_runtime_catalog_interface_streams_are");
    tell!(
        "terminal.affordance_descriptor_authority_copy",
        DESCRIPTOR_AUTHORITY_COPY = DESCRIPTOR_AUTHORITY_COPY
    );
    tell!(
        "terminal.gates_descriptor_authority_copy_runtime",
        DESCRIPTOR_AUTHORITY_COPY = DESCRIPTOR_AUTHORITY_COPY
    );
    tell!("terminal.runtime_capsule_to_capsule_actions_stay");
}

pub(super) fn print_cli_terminal_contract(snapshot: &HomeSnapshot) {
    let contract = command_contract();
    let terminal = contract.terminal;
    print_cli_page_header(snapshot, say!("terminal.terminal"));
    tell!("terminal.home_cli_terminal_contract");
    tell!(
        "terminal.renderer_renderer",
        renderer = terminal
            .renderer
            .as_deref()
            .unwrap_or(told!("terminal.runtime_owned_pty_terminal_projection"))
    );
    tell!(
        "terminal.entrypoint_entrypoint",
        entrypoint = terminal
            .entrypoint
            .as_deref()
            .unwrap_or(told!("terminal.snapshot_dashboard_with_shared_high_level"))
    );
    tell!("terminal.transport_transport", transport = terminal.transport.as_deref().unwrap_or("home_snapshot"));
    tell!("terminal.input_input", input = terminal
            .input
            .as_deref()
            .unwrap_or(told!("terminal.keyboard_paste_mouse_and_resize_events_2")));
    if !contract.controls.is_empty() {
        println!();
        tell!("terminal.controls");
        for control in contract.controls {
            println!(
                "  {:<9} {}",
                control.key,
                words::again(&control.description)
            );
        }
    }
}
