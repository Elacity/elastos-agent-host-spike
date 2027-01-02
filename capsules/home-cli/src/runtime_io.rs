fn command_contract() -> CommandContract {
    let contract: CommandContract =
        serde_json::from_str(COMMAND_CONTRACT_JSON).expect("valid Home CLI command contract");
    assert_eq!(
        contract.schema, "elastos.home-cli.command-contract/v1",
        "Home CLI command definitions are incompatible"
    );
    contract
}

fn normalize_contract_command(input: &str) -> String {
    let query = input.trim().to_lowercase();
    if query.is_empty() {
        return String::new();
    }
    for command in command_contract().commands {
        if command.name == query || command.aliases.iter().any(|alias| alias == &query) {
            return command.name;
        }
    }
    query
}

fn normalize_lookup(input: &str) -> String {
    input.trim().to_lowercase()
}

#[cfg(test)]
fn contract_commands_for(surface: &str) -> Vec<CommandSpec> {
    command_contract()
        .commands
        .into_iter()
        .filter(|command| {
            command.surface.is_empty() || command.surface.iter().any(|item| item == surface)
        })
        .collect()
}

fn with_client<F, R>(f: F) -> R
where
    F: FnOnce(&mut RuntimeClient) -> R,
{
    CLIENT.with(|client| f(&mut client.borrow_mut()))
}

fn resource_invoke(
    token: &str,
    uri: &str,
    operation: &str,
    body: &serde_json::Value,
) -> Result<serde_json::Value> {
    with_client(
        |client| match client.resource_invoke(uri, operation, body, token) {
            Ok(value) => Ok(value),
            Err(err) => Err(anyhow!(
                say!("terminal.action_operation_uri_failed_err"),
                operation = operation,
                uri = uri,
                err = err
            )),
        },
    )
}

fn storage_read_utf8(token: &str, path: &str) -> Result<Vec<u8>> {
    let body = serde_json::json!({
        "path": path,
        "encoding": "utf8",
    });
    let result = resource_invoke(token, path, "read", &body)?;
    storage_read_bytes_from_result(&result)
}

fn storage_result_body(result: &serde_json::Value) -> Result<&serde_json::Value> {
    let response = result.get("response").unwrap_or(result);
    if response.get("type").and_then(|value| value.as_str()) == Some("resource_result") {
        return response
            .get("result")
            .ok_or_else(|| anyhow!("resource_result response missing result"));
    }
    Ok(response)
}

fn storage_read_bytes_from_result(result: &serde_json::Value) -> Result<Vec<u8>> {
    let body = storage_result_body(result)?;
    if body.get("status").and_then(|value| value.as_str()) == Some("error") {
        let code = body
            .get("code")
            .and_then(|value| value.as_str())
            .unwrap_or("read_failed");
        let message = body
            .get("message")
            .and_then(|value| value.as_str())
            .unwrap_or("localhost/read failed");
        return Err(anyhow!("localhost/read failed: {}: {}", code, message));
    }
    if body.get("type").and_then(|value| value.as_str()) == Some("error") {
        let code = body
            .get("code")
            .and_then(|value| value.as_str())
            .unwrap_or("read_failed");
        let message = body
            .get("message")
            .and_then(|value| value.as_str())
            .unwrap_or("localhost/read failed");
        return Err(anyhow!("localhost/read failed: {}: {}", code, message));
    }
    let data = body
        .get("data")
        .map(|value| {
            value
                .get("content")
                .or_else(|| value.get("data"))
                .unwrap_or(value)
        })
        .or_else(|| body.get("content"))
        .ok_or_else(|| anyhow!("localhost/read response missing data"))?;

    if let Some(bytes) = data.as_array() {
        return Ok(bytes
            .iter()
            .filter_map(|value| value.as_u64().map(|byte| byte as u8))
            .collect());
    }

    if let Some(text) = data.as_str() {
        return Ok(text.as_bytes().to_vec());
    }

    Err(anyhow!("localhost/read returned unsupported data shape"))
}

fn storage_write(token: &str, path: &str, content: Vec<u8>) -> Result<()> {
    resource_invoke(
        token,
        path,
        "write",
        &serde_json::json!({
            "path": path,
            "content": content,
            "append": false,
        }),
    )?;
    Ok(())
}

fn main() -> Result<()> {
    let session_root = std::env::args()
        .nth(1)
        .ok_or_else(|| anyhow!(say!("terminal.home_cli_capsule_missing_session_root")))?;
    // Home exposes just this snapshot and intent on its renderer connection.
    let (read_token, write_token) = (String::new(), String::new());
    let snapshot_path = format!("{}/snapshot.json", session_root.trim_end_matches('/'));
    let intent_path = format!("{}/intent.json", session_root.trim_end_matches('/'));
    let snapshot = load_snapshot(&read_token, &snapshot_path)?;

    dashboard_loop(
        &read_token,
        &snapshot_path,
        snapshot,
        &write_token,
        &intent_path,
    )
}

fn load_snapshot(read_token: &str, snapshot_path: &str) -> Result<HomeSnapshot> {
    Ok(serde_json::from_slice(&storage_read_utf8(
        read_token,
        snapshot_path,
    )?)?)
}

fn snapshot_render_fingerprint(snapshot: &HomeSnapshot) -> String {
    format!("{snapshot:?}")
}

fn apply_tui_snapshot_refresh(
    snapshot: &mut HomeSnapshot,
    fingerprint: &mut String,
    next_snapshot: HomeSnapshot,
) -> bool {
    let next_fingerprint = snapshot_render_fingerprint(&next_snapshot);
    if *fingerprint == next_fingerprint {
        return false;
    }
    *snapshot = next_snapshot;
    *fingerprint = next_fingerprint;
    true
}

fn dashboard_loop(
    read_token: &str,
    snapshot_path: &str,
    snapshot: HomeSnapshot,
    write_token: &str,
    intent_path: &str,
) -> Result<()> {
    if should_use_tui() {
        dashboard_tui_loop(
            read_token,
            snapshot_path,
            snapshot,
            write_token,
            intent_path,
        )
    } else {
        dashboard_line_loop(
            read_token,
            snapshot_path,
            snapshot,
            write_token,
            intent_path,
        )
    }
}

fn should_use_tui() -> bool {
    if let Ok(mode) = std::env::var("ELASTOS_HOME_TUI") {
        return matches!(mode.as_str(), "1" | "true" | "yes");
    }

    if std::env::var("ELASTOS_TERM_COLS").is_ok() && std::env::var("ELASTOS_TERM_ROWS").is_ok() {
        return true;
    }

    io::stdin().is_terminal() && io::stdout().is_terminal()
}

fn dashboard_tui_loop(
    read_token: &str,
    snapshot_path: &str,
    mut snapshot: HomeSnapshot,
    write_token: &str,
    intent_path: &str,
) -> Result<()> {
    let mut state = TuiState::for_home(&snapshot);
    let _guard = TerminalGuard::enter()?;
    let mut snapshot_fingerprint = snapshot_render_fingerprint(&snapshot);
    let mut needs_render = true;

    loop {
        if needs_render {
            render_tui(&snapshot, &state)?;
            needs_render = false;
        }

        let key = read_ui_key()?;
        if key == UiKey::None {
            if let Ok(next_snapshot) = load_snapshot(read_token, snapshot_path) {
                if apply_tui_snapshot_refresh(
                    &mut snapshot,
                    &mut snapshot_fingerprint,
                    next_snapshot,
                ) {
                    needs_render = true;
                }
            }
            continue;
        }
        match key {
            UiKey::Quit => {
                write_intent(write_token, intent_path, quit_action(&snapshot))?;
                return Ok(());
            }
            UiKey::Refresh => {
                write_intent(write_token, intent_path, "refresh")?;
                return Ok(());
            }
            UiKey::Help => {
                state.show_help = !state.show_help;
                state.notice = None;
                needs_render = true;
            }
            UiKey::Left => {
                state.prev_tab();
                state.notice = None;
                needs_render = true;
            }
            UiKey::Right => {
                state.next_tab();
                state.notice = None;
                needs_render = true;
            }
            UiKey::Up => {
                state.move_prev(&snapshot);
                state.notice = None;
                needs_render = true;
            }
            UiKey::Down => {
                state.move_next(&snapshot);
                state.notice = None;
                needs_render = true;
            }
            UiKey::Enter => {
                state.notice = state.desktop_only_notice(&snapshot);
                needs_render = true;
                if let Some(action_id) = state.activate(&snapshot) {
                    write_intent(write_token, intent_path, &action_id)?;
                    return Ok(());
                }
            }
            UiKey::MarkRead => {
                if state.tab == Tab::Inbox {
                    if let Some(action_id) =
                        selected_notification_read_action(&snapshot, state.inbox_index)
                    {
                        write_intent(write_token, intent_path, &action_id)?;
                        return Ok(());
                    }
                }
            }
            UiKey::Dismiss => {
                if state.tab == Tab::Inbox {
                    if let Some(action_id) =
                        selected_notification_dismiss_action(&snapshot, state.inbox_index)
                    {
                        write_intent(write_token, intent_path, &action_id)?;
                        return Ok(());
                    }
                }
            }
            UiKey::Digit(index) => {
                let quick_actions = quick_launch_action_indices(&snapshot);
                if let Some(action_idx) = quick_actions.get(index.saturating_sub(1)).copied() {
                    state.tab = Tab::Home;
                    state.home_index = index.saturating_sub(1).min(quick_actions.len() - 1);
                    state.notice = None;
                    let action = &snapshot.actions[action_idx];
                    write_intent(write_token, intent_path, &action.id)?;
                    return Ok(());
                }
            }
            UiKey::Mouse(event) => {
                if state.handle_mouse(event, term_cols(), &snapshot) {
                    state.notice = None;
                    needs_render = true;
                }
            }
            UiKey::None => {}
        }
    }
}

fn dashboard_line_loop(
    read_token: &str,
    snapshot_path: &str,
    mut snapshot: HomeSnapshot,
    write_token: &str,
    intent_path: &str,
) -> Result<()> {
    loop {
        render_line_dashboard(&snapshot)?;
        print!(
            "{}",
            said!("terminal.select_action_number_r_refresh_q_exit_help")
        );
        io::stdout().flush()?;

        if !stdin_has_input(LIVE_REFRESH_POLL_MS)? {
            if let Ok(next_snapshot) = load_snapshot(read_token, snapshot_path) {
                snapshot = next_snapshot;
            }
            continue;
        }

        let mut input = String::new();
        if io::stdin().read_line(&mut input)? == 0 {
            write_intent(write_token, intent_path, quit_action(&snapshot))?;
            return Ok(());
        }

        let trimmed = input.trim();
        if trimmed.is_empty() {
            continue;
        }

        match trimmed {
            "q" | "quit" | "/quit" | "/q" => {
                write_intent(write_token, intent_path, quit_action(&snapshot))?;
                return Ok(());
            }
            "r" | "refresh" | "/refresh" => {
                write_intent(write_token, intent_path, "refresh")?;
                return Ok(());
            }
            "?" | "help" | "/help" => {
                print_line_help(&snapshot)?;
                continue;
            }
            _ => {}
        }

        if let Some(result) = cli_invoke_intent(trimmed, &snapshot) {
            match result {
                Ok(invoke) => {
                    write_invoke_intent(write_token, intent_path, invoke)?;
                    return Ok(());
                }
                Err(error) => {
                    println!();
                    tell!("terminal.invoke_error", error = error);
                    wait_for_enter()?;
                    continue;
                }
            }
        }

        match people_line_action(trimmed, &snapshot) {
            Ok(Some(action_id)) => {
                write_intent(write_token, intent_path, &action_id)?;
                return Ok(());
            }
            Ok(None) => {}
            Err(error) => {
                println!();
                tell!("terminal.people_error", error = error);
                wait_for_enter()?;
                continue;
            }
        }

        match system_line_action(trimmed, &snapshot) {
            Ok(Some(action_id)) => {
                write_intent(write_token, intent_path, &action_id)?;
                return Ok(());
            }
            Ok(None) => {}
            Err(error) => {
                println!();
                tell!("terminal.system_error", error = error);
                wait_for_enter()?;
                continue;
            }
        }

        if handle_shared_line_command(trimmed, &snapshot)? {
            wait_for_enter()?;
            continue;
        }

        let Ok(index) = trimmed.parse::<usize>() else {
            tell!(
                "terminal.unknown_command_trimmed_type_for_help",
                trimmed = trimmed
            );
            wait_for_enter()?;
            continue;
        };

        let quick_actions = quick_launch_action_indices(&snapshot);
        let Some(action_idx) = quick_actions.get(index.saturating_sub(1)).copied() else {
            tell!(
                "terminal.no_action_index_pick_1_quick_actions",
                index = index,
                quick_actions = quick_actions.len()
            );
            wait_for_enter()?;
            continue;
        };
        let action = &snapshot.actions[action_idx];

        if !action.ready {
            tell!(
                "terminal.label_is_not_ready_reason",
                label = action.label,
                reason = action
                    .reason
                    .as_deref()
                    .unwrap_or(told!("terminal.missing_prerequisites"))
            );
            wait_for_enter()?;
            continue;
        }

        write_intent(write_token, intent_path, &action.id)?;
        return Ok(());
    }
}

fn quit_action(snapshot: &HomeSnapshot) -> &'static str {
    if snapshot.session.mode == "browser_pty" {
        DESKTOP_SWITCH
    } else {
        "quit"
    }
}

fn write_intent(write_token: &str, intent_path: &str, action: &str) -> Result<()> {
    storage_write(write_token, intent_path, home_intent_payload(action, None)?)
}

fn write_invoke_intent(
    write_token: &str,
    intent_path: &str,
    invoke: HomeInvokeIntent,
) -> Result<()> {
    storage_write(
        write_token,
        intent_path,
        home_intent_payload("invoke", Some(invoke))?,
    )
}

fn home_intent_payload(action: &str, invoke: Option<HomeInvokeIntent>) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec_pretty(&HomeIntent { action, invoke })?)
}
