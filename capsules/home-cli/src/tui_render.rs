fn render_tui(snapshot: &HomeSnapshot, state: &TuiState) -> Result<()> {
    let cols = term_cols();
    let rows = term_rows();
    let screen = build_tui_screen(snapshot, state, cols, rows);

    print!("{}", screen);
    io::stdout().flush()?;
    Ok(())
}

fn build_tui_screen(snapshot: &HomeSnapshot, state: &TuiState, cols: usize, rows: usize) -> String {
    let cols = terminal_paint_cols(cols);
    let body_width = cols.saturating_sub(4);
    let mut screen = String::new();
    let mut body = String::new();
    // Steady-state redraws repaint from the home position and clear to the end of the
    // alternate screen. This avoids old tail lines surviving shorter frames without
    // bringing back the heavier full-screen clear on every keypress.
    screen.push_str("\x1b[H\x1b[J");
    push_screen_line(&mut screen, &render_tabs(state, cols));
    push_screen_line(&mut screen, &rule(cols));

    if state.show_help {
        render_help_tab(&mut body, body_width);
    } else {
        match state.tab {
            Tab::Home => render_home_tab(&mut body, snapshot, state, body_width),
            Tab::Inbox => render_inbox_tab(&mut body, snapshot, state, body_width),
            Tab::People => render_people_tab(&mut body, snapshot, state, body_width),
            Tab::Apps => render_apps_tab(&mut body, snapshot, state, body_width),
            Tab::System => render_system_tab(&mut body, snapshot, state, body_width),
        }
    }

    if let Some(notice) = state
        .notice
        .as_deref()
        .or(snapshot.notice.as_deref())
        .filter(|notice| should_render_notice(notice))
    {
        push_screen_blank(&mut body);
        push_screen_line(&mut body, &section_title(say!("terminal.notice"), cols));
        for line in wrap_text(notice, body_width) {
            push_screen_line(&mut body, &format!("  {}", line));
        }
    }

    let header_lines = 2usize;
    let footer_lines = 3usize;
    let body_rows = rows.saturating_sub(header_lines + footer_lines);
    let body_lines = push_bounded_screen_body(&mut screen, &body, body_rows, cols);
    if body_lines < body_rows {
        for _ in 0..(body_rows - body_lines) {
            push_screen_blank(&mut screen);
        }
    }

    push_screen_blank(&mut screen);
    push_screen_line(&mut screen, &rule(cols));
    push_screen_line(&mut screen, &fit_line(tui_footer_text(state), cols));
    trim_trailing_screen_newline(&mut screen);
    screen
}

fn tui_footer_text(state: &TuiState) -> &'static str {
    if state.show_help {
        TUI_HELP_FOOTER_TEXT
    } else {
        TUI_FOOTER_TEXT
    }
}

fn terminal_paint_cols(cols: usize) -> usize {
    // Leave the final terminal column untouched. xterm-compatible terminals can
    // enter autowrap after a full-width line, and the following CRLF may scroll
    // the first row off the viewport.
    cols.saturating_sub(1).max(20)
}

fn push_bounded_screen_body(
    screen: &mut String,
    body: &str,
    max_rows: usize,
    cols: usize,
) -> usize {
    if max_rows == 0 {
        return 0;
    }
    let lines = body.split_terminator("\r\n").collect::<Vec<_>>();
    if lines.len() <= max_rows {
        let rendered = lines.len();
        for line in lines {
            push_screen_line(screen, line);
        }
        return rendered;
    }

    let visible_rows = max_rows.saturating_sub(1);
    for line in lines.iter().take(visible_rows) {
        push_screen_line(screen, line);
    }
    push_screen_line(screen, &fit_line("  ...", cols));
    max_rows
}

fn trim_trailing_screen_newline(screen: &mut String) {
    if screen.ends_with("\r\n") {
        screen.truncate(screen.len().saturating_sub(2));
    }
}

fn render_help_tab(buf: &mut String, width: usize) {
    push_screen_line(buf, say!("terminal.home_cli_controls"));
    push_screen_blank(buf);
    for line in tui_control_help_lines() {
        for wrapped in wrap_text(&line, width) {
            push_screen_line(buf, &wrapped);
        }
    }
}

fn tui_control_help_lines() -> Vec<String> {
    command_contract()
        .controls
        .into_iter()
        .map(|control| {
            format!(
                "  {:<12} {}",
                control.key,
                words::again(&control.description)
            )
        })
        .collect()
}

fn render_home_tab(buf: &mut String, snapshot: &HomeSnapshot, state: &TuiState, width: usize) {
    let total_width = width.max(60);
    let text_width = total_width.saturating_sub(2);
    let primary_actions = quick_launch_action_indices(snapshot);
    let active_notice = current_notice(state, snapshot);
    for line in render_home_actions(snapshot, &primary_actions, state.home_index, text_width) {
        push_screen_line(buf, &format!("  {}", fit_line(&line, total_width)));
    }

    let alerts = alerts_lines(snapshot, text_width, active_notice);
    if !alerts.is_empty() {
        push_screen_blank(buf);
        push_screen_line(
            buf,
            &format!(
                "  {}",
                fit_line(say!("terminal.needs_attention_2"), total_width)
            ),
        );
        for line in alerts {
            push_screen_line(buf, &format!("  {}", fit_line(&line, total_width)));
        }
    }

    if let Some(next) = home_next_step(snapshot, active_notice) {
        push_screen_blank(buf);
        push_screen_line(
            buf,
            &format!("  {}", fit_line(say!("terminal.next"), total_width)),
        );
        push_screen_line(buf, &format!("  {}", fit_line(&next, total_width)));
    }
}

fn render_inbox_tab(buf: &mut String, snapshot: &HomeSnapshot, state: &TuiState, width: usize) {
    let total_width = width.max(60);
    let column_width = column_width(total_width);
    let mut left = Vec::new();
    let mut right = Vec::new();

    let entries = notification_entries(snapshot);
    let list = if entries.is_empty() {
        vec![say!("terminal.no_inbox_entries_waiting_2").to_string()]
    } else {
        entries
            .iter()
            .enumerate()
            .map(|(idx, entry)| {
                format!(
                    "{} {} [{}{}]",
                    selected_marker(idx == state.inbox_index),
                    entry.title,
                    entry.severity,
                    if entry.read { "" } else { ", new" }
                )
            })
            .collect::<Vec<_>>()
    };
    push_section_lines(&mut left, say!("terminal.inbox"), &list);

    let overview = vec![
        format!(
            say!("terminal.unread_unread_count"),
            unread_count = snapshot.notifications.unread_count
        ),
        format!(
            say!("terminal.attention_attention_count"),
            attention_count = snapshot.notifications.attention_count
        ),
        format!(say!("terminal.entries_entries"), entries = entries.len()),
    ];
    push_section_lines(&mut left, say!("terminal.overview"), &overview);

    if let Some(entry) = selected_notification(snapshot, state.inbox_index) {
        let mut details = vec![
            format!(say!("terminal.title_title"), title = entry.title),
            format!(
                say!("terminal.severity_severity"),
                severity = entry.severity
            ),
            format!(
                say!("terminal.source_source_app"),
                source_app = entry.source_app
            ),
            format!(
                say!("terminal.state_read"),
                read = if entry.read { "read" } else { "unread" }
            ),
        ];
        details.extend(wrap_with_label(
            say!("terminal.body"),
            &entry.body,
            column_width,
        ));
        let action = selected_notification_action(snapshot, state.inbox_index);
        let desktop_only = action.as_ref().is_some_and(|action| {
            !action.ready
                && action
                    .id
                    .starts_with(INBOX_NOTIFICATION_HANDOFF_ACTION_PREFIX)
        });
        if desktop_only {
            details.push(say!("terminal.action_open_inbox_on_the_desktop_to_answer").to_string());
        } else if let Some(action) = action {
            details.push(format!(say!("terminal.action_label"), label = action.label));
            details.push(format!(
                say!("terminal.actionuse_ready"),
                ready = if action.ready { "ready" } else { "blocked" }
            ));
            details.push(
                if action
                    .id
                    .starts_with(INBOX_NOTIFICATION_HANDOFF_ACTION_PREFIX)
                {
                    say!("terminal.enter_open_desktop_inbox_for_review").to_string()
                } else {
                    say!("terminal.enter_run_this_inbox_action_and_return_here").to_string()
                },
            );
            if let Some(reason) = &action.reason {
                details.extend(wrap_with_label(
                    say!("terminal.setup_2"),
                    reason,
                    column_width,
                ));
            }
        } else if entry.action_ref.is_some() {
            details.push(say!("terminal.action_no_longer_available").to_string());
        } else {
            details.push(say!("terminal.action_informational_only").to_string());
        }
        details.push("m          mark this inbox entry read".to_string());
        details.push("d          dismiss this inbox entry".to_string());
        push_section_lines(&mut right, say!("terminal.selected"), &details);
    }

    render_two_columns(buf, &left, &right, total_width);
}

fn render_people_tab(buf: &mut String, snapshot: &HomeSnapshot, state: &TuiState, width: usize) {
    let total_width = width.max(60);
    let column_width = column_width(total_width);
    let mut left = Vec::new();
    let mut right = Vec::new();

    push_section_lines(
        &mut left,
        say!("terminal.my_profile"),
        &people_profile_lines(snapshot, column_width),
    );
    push_section_lines(
        &mut left,
        say!("terminal.people"),
        &people_contact_lines(snapshot, column_width),
    );

    push_section_lines(
        &mut right,
        say!("terminal.online"),
        &[say!("terminal.open_people_from_home_to_see_signed_online").to_string()],
    );

    let people_actions = people_actions(snapshot);
    if !people_actions.is_empty() {
        let actions = people_actions
            .iter()
            .enumerate()
            .map(|(slot, action)| {
                format!(
                    "{} {} [{}]",
                    selected_marker(slot == state.people_index),
                    action.label,
                    if action.ready { "ready" } else { "setup" }
                )
            })
            .collect::<Vec<_>>();
        push_section_lines(&mut left, say!("terminal.actions"), &actions);
    }

    if let Some(action) = selected_people_action(snapshot, state.people_index) {
        let mut profile = vec![
            format!(say!("terminal.action_label"), label = action.label),
            format!(
                say!("terminal.state_ready"),
                ready = if action.ready { "ready" } else { "setup" }
            ),
            format!(say!("terminal.command_command"), command = action.command),
        ];
        if let Some(reason) = &action.reason {
            profile.extend(wrap_with_label(say!("terminal.prep"), reason, column_width));
        } else {
            profile.push(say!("terminal.enter_run_this_people_action_and_return_home").to_string());
        }
        profile.extend(wrap_with_label(
            say!("terminal.what"),
            &action.description,
            column_width,
        ));
        push_section_lines(&mut right, say!("terminal.selected_action"), &profile);
    }

    render_two_columns(buf, &left, &right, total_width);
}

fn render_apps_tab(buf: &mut String, snapshot: &HomeSnapshot, state: &TuiState, width: usize) {
    let total_width = width.max(60);
    let column_width = column_width(total_width);
    let mut left = Vec::new();
    let mut right = Vec::new();

    let entries = app_entries(snapshot);
    let list = render_app_list(&entries, state.app_index);
    push_section_lines(&mut left, say!("terminal.apps"), &list);

    if let Some(entry) = entries.get(state.app_index.min(entries.len().saturating_sub(1))) {
        let mut details = if entry.action_id.as_deref() == Some("chat-room") {
            chat_room_app_detail_lines(snapshot, entry, column_width)
        } else {
            let mut details = vec![
                format!(say!("terminal.surface_name"), name = entry.name),
                format!(say!("terminal.state_state"), state = entry.state),
                format!(
                    say!("terminal.category_category"),
                    category = entry.category
                ),
            ];
            if let Some(viewer) = app_entry_viewer_label(entry) {
                details.push(format!(say!("terminal.opens_with_viewer"), viewer = viewer));
            }
            let accepted_content = accepted_content_for_viewer(snapshot, &entry.name);
            if !accepted_content.is_empty() {
                details.push(format!(
                    say!("terminal.accepts_accepted_content_2"),
                    accepted_content = accepted_content.join(", ")
                ));
            }
            if let Some(capsule) = find_capsule_fact(snapshot, &entry.name) {
                let requirements = capsule_requirement_titles(snapshot, capsule);
                if !requirements.is_empty() {
                    details.push(format!(
                        say!("terminal.needs_requirements_2"),
                        requirements = requirements.join(", ")
                    ));
                }
            }
            let available = capsule_executable_action_labels(snapshot, &entry.name);
            if !available.is_empty() {
                details.push(format!(
                    say!("terminal.available_available_2"),
                    available = available.join(", ")
                ));
            }
            details.extend(wrap_with_label(
                say!("terminal.what_it_does"),
                &entry.description,
                column_width,
            ));
            details.extend(wrap_with_label(
                say!("terminal.command"),
                &entry.command,
                column_width,
            ));
            details
        };
        if let Some(action) = selected_app_action(snapshot, state.app_index) {
            if action.ready {
                details.push(if entry.is_control {
                    say!("terminal.enter_run_this_room_action_and_return_here").to_string()
                } else {
                    say!("terminal.enter_launch_from_home").to_string()
                });
            } else {
                details.push(if entry.is_control {
                    say!("terminal.enter_room_action_not_ready_yet").to_string()
                } else {
                    say!("terminal.enter_not_ready_from_home_yet").to_string()
                });
                if let Some(reason) = &action.reason {
                    details.extend(wrap_with_label(
                        say!("terminal.setup_2"),
                        reason,
                        column_width,
                    ));
                }
            }
        } else if entry.action_id.as_deref() == Some("chat-room") {
            details.push(say!("terminal.enter_no_direct_launch_review_the_room").to_string());
        } else {
            details
                .push(say!("terminal.enter_read_only_in_home_cli_use_desktop_or_an").to_string());
        }
        push_section_lines(&mut right, &entry.label, &details);
    }

    render_two_columns(buf, &left, &right, total_width);
}

fn render_system_tab(buf: &mut String, snapshot: &HomeSnapshot, state: &TuiState, width: usize) {
    let total_width = width.max(60);
    let column_width = column_width(total_width);
    let mut left = Vec::new();
    let mut right = Vec::new();

    let actions = system_actions(snapshot);
    let action_lines = actions
        .iter()
        .enumerate()
        .map(|(slot, action)| {
            format!(
                "{} {} [{}]",
                selected_marker(slot == state.system_index),
                action.label,
                system_action_state_label(action)
            )
        })
        .collect::<Vec<_>>();
    push_section_lines(&mut left, say!("terminal.shell"), &action_lines);
    push_section_lines(
        &mut left,
        say!("terminal.status"),
        &system_status_summary_lines(snapshot),
    );

    if let Some(action) = selected_system_action(snapshot, state.system_index) {
        let mut details = vec![
            format!(say!("terminal.action_label"), label = action.label),
            format!(
                say!("terminal.state_action"),
                action = system_action_state_label(&action)
            ),
            format!(say!("terminal.command_command"), command = action.command),
        ];
        if let Some(reason) = &action.reason {
            details.extend(wrap_with_label(say!("terminal.info"), reason, column_width));
        } else {
            details.push(say!("terminal.enter_switch_active_home_shell").to_string());
        }
        details.extend(wrap_with_label(
            say!("terminal.scope"),
            &action.description,
            column_width,
        ));
        push_section_lines(&mut right, say!("terminal.action"), &details);
    }

    render_two_columns(buf, &left, &right, total_width);
}

fn push_screen_line(buf: &mut String, line: &str) {
    buf.push_str(line);
    buf.push_str("\r\n");
}

fn push_screen_blank(buf: &mut String) {
    buf.push_str("\r\n");
}

fn render_tabs(state: &TuiState, cols: usize) -> String {
    let tabs = (state.tabs.iter())
        .map(|tab| render_tab(state.tab == *tab, &words::again(tab.label())))
        .collect::<Vec<_>>()
        .join("  ");
    pad_ansi_line(&tabs, cols)
}

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Tab::Home => say!("terminal.home"),
            Tab::Inbox => say!("terminal.inbox"),
            Tab::People => say!("terminal.people"),
            Tab::Apps => say!("terminal.apps"),
            Tab::System => say!("terminal.system"),
        }
    }
}

fn render_tab(active: bool, label: &str) -> String {
    if active {
        format!("\x1b[30;46;1m {} \x1b[0m", label)
    } else {
        format!("\x1b[2m{}\x1b[0m", label)
    }
}

fn render_two_columns(buf: &mut String, left: &[String], right: &[String], total_width: usize) {
    let total_width = total_width.max(60);
    if total_width < 90 {
        for line in left {
            push_screen_line(buf, &format!("  {}", fit_line(line, total_width)));
        }
        if !left.is_empty() && !right.is_empty() {
            push_screen_blank(buf);
        }
        for line in right {
            push_screen_line(buf, &format!("  {}", fit_line(line, total_width)));
        }
        return;
    }

    let gutter = 3usize;
    let left_width = (total_width - gutter) / 2;
    let right_width = total_width - gutter - left_width;
    let rows = left.len().max(right.len());

    for idx in 0..rows {
        let left_line = left
            .get(idx)
            .map(|line| fit_line(line, left_width))
            .unwrap_or_else(|| " ".repeat(left_width));
        let right_line = right
            .get(idx)
            .map(|line| fit_line(line, right_width))
            .unwrap_or_else(|| " ".repeat(right_width));
        push_screen_line(
            buf,
            &format!("  {}{}{}", left_line, " ".repeat(gutter), right_line),
        );
    }
}

fn push_section_lines(target: &mut Vec<String>, title: &str, lines: &[String]) {
    target.push(title.to_string());
    target.extend(lines.iter().cloned());
}

fn wrap_with_label(label: &str, text: &str, width: usize) -> Vec<String> {
    let label = words::again(label);
    let first_width = width.saturating_sub(label.len() + 2).max(12);
    let rest_width = width.max(20);
    let wrapped = wrap_text(text, first_width);
    let mut lines = Vec::new();
    if let Some(first) = wrapped.first() {
        lines.push(format!("{:<10} {}", label, first));
        for line in wrapped.iter().skip(1) {
            lines.push(format!(
                "{:<10} {}",
                "",
                fit_line(line, rest_width.saturating_sub(11))
            ));
        }
    }
    lines
}

fn column_width(total_width: usize) -> usize {
    if total_width < 90 {
        total_width.max(20)
    } else {
        ((total_width - 3) / 2).max(20)
    }
}

fn selected_marker(selected: bool) -> &'static str {
    if selected {
        ">"
    } else {
        " "
    }
}

fn people_overview_lines(snapshot: &HomeSnapshot, width: usize) -> Vec<String> {
    let mut lines = people_profile_lines(snapshot, width);
    lines.push(format!(
        say!("terminal.contacts_contacts"),
        contacts = snapshot.people.contacts.len()
    ));
    lines
}

fn people_profile_lines(snapshot: &HomeSnapshot, width: usize) -> Vec<String> {
    let mut lines = vec![
        format!(
            say!("terminal.display_snapshot"),
            snapshot = display_name(snapshot)
        ),
        format!(
            say!("terminal.identity_snapshot_2"),
            snapshot = identity_summary(snapshot)
        ),
    ];
    if !snapshot.user.trim().is_empty() && snapshot.user != display_name(snapshot) {
        lines.extend(wrap_with_label(
            say!("terminal.user"),
            &snapshot.user,
            width,
        ));
    }
    lines
}

fn people_contact_lines(snapshot: &HomeSnapshot, width: usize) -> Vec<String> {
    if snapshot.people.contacts.is_empty() {
        return vec![say!("terminal.no_contacts_yet_open_people_from_home_to_see").to_string()];
    }
    snapshot
        .people
        .contacts
        .iter()
        .take(8)
        .flat_map(|contact| {
            let mut lines = vec![format!(
                "{} - {}",
                people_contact_display_name(contact, say!("terminal.person")),
                if contact.relationship.trim().is_empty() {
                    "connected"
                } else {
                    contact.relationship.as_str()
                }
            )];
            let mut details = Vec::new();
            if let Some(handle) = contact
                .handle
                .as_deref()
                .filter(|value| !value.trim().is_empty())
            {
                details.push(handle.to_string());
            }
            if let Some(device) = contact
                .device_label
                .as_deref()
                .filter(|value| !value.trim().is_empty())
            {
                details.push(device.to_string());
            }
            if people_contact_conversation(contact).is_some() {
                lines.push(format!(
                    say!("terminal.message_people_message_contact_id"),
                    contact_id = contact.contact_id
                ));
            }
            if !contact.contact_id.trim().is_empty() {
                lines.push(format!(
                    say!("terminal.remove_people_remove_contact_id"),
                    contact_id = contact.contact_id
                ));
            }
            if !details.is_empty() {
                lines.extend(wrap_with_label(" ", &details.join(" - "), width));
            }
            lines
        })
        .collect()
}

fn people_debug_lines(snapshot: &HomeSnapshot) -> Vec<String> {
    let mut lines = vec![
        format!(say!("terminal.you_user"), user = snapshot.user),
        format!(
            say!("terminal.nick_snapshot_2"),
            snapshot = display_name(snapshot)
        ),
        format!(
            say!("terminal.identity_snapshot_2"),
            snapshot = identity_summary(snapshot)
        ),
        format!(
            say!("terminal.contactsschema_schema"),
            schema = snapshot.people.schema
        ),
        format!(
            say!("terminal.contacts_contact_count"),
            contact_count = snapshot.people.contact_count
        ),
        format!(
            say!("terminal.network_snapshot_2"),
            snapshot = network_summary(snapshot)
        ),
        format!(
            say!("terminal.source_name"),
            name = snapshot
                .source
                .as_ref()
                .map(|source| source.name.as_str())
                .unwrap_or("unknown")
        ),
        format!(
            say!("terminal.profile_snapshot"),
            snapshot = action_state_label(action_by_id(snapshot, "identity-nickname-set"))
        ),
        format!(
            say!("terminal.peers_peer_count"),
            peer_count = format!(
                say!("terminal.peer_count_endpoints_reachable"),
                peer_count = snapshot.runtime.peer_count.unwrap_or_default()
            )
        ),
    ];
    if let Some(ticket) = &snapshot.runtime.ticket {
        lines.push(format!(
            say!("terminal.ticket_ticket"),
            ticket = truncate(ticket, 42)
        ));
    } else {
        lines.push(say!("terminal.ticket_waiting_for_runtime").to_string());
    }
    for contact in snapshot.people.contacts.iter().take(3) {
        if let Some(last_seen_at) = contact.last_seen_at {
            lines.push(format!(
                say!("terminal.contactseen_contact_last_seen_at"),
                contact = people_contact_display_name(contact, say!("terminal.person")),
                last_seen_at = last_seen_at
            ));
        }
    }
    lines.push(format!(
        say!("terminal.roomguests_allow_guest_invites"),
        allow_guest_invites = if snapshot.room.allow_guest_invites {
            "public join requests enabled"
        } else {
            "public join requests disabled"
        }
    ));
    lines.push(format!(
        say!("terminal.roomusers_allow_member_invites"),
        allow_member_invites = if snapshot.room.allow_member_invites {
            say!("terminal.elastos_user_invites_enabled")
        } else {
            say!("terminal.elastos_user_invites_disabled")
        }
    ));
    lines.push(format!(
        say!("terminal.roomreqs_pending_count"),
        pending_count = snapshot.room.pending_count
    ));
    lines.push(format!(
        say!("terminal.roomweb_active_session_count"),
        active_session_count = snapshot.room.active_session_count
    ));
    lines.push(say!("terminal.manage_elastos_identity_nickname_set").to_string());
    lines
}

fn spaces_summary_lines() -> Vec<String> {
    vec![
        say!("terminal.public_shared_files_root_for_things_you_want").to_string(),
        say!("terminal.local_scratch_space_for_temporary_work_and").to_string(),
        say!("terminal.webspaces_named_handles_into_content_peers").to_string(),
    ]
}

fn apps_summary_lines(snapshot: &HomeSnapshot) -> Vec<String> {
    let entries = app_entries(snapshot)
        .into_iter()
        .filter(|entry| !entry.is_control)
        .collect::<Vec<_>>();
    let mut lines = Vec::new();
    let mut last_category = "";
    for entry in entries.into_iter().take(8) {
        if entry.category != last_category {
            lines.push(format!("{}:", entry.category));
            last_category = entry.category;
        }
        lines.push(format!(
            "  {} [{}]",
            app_entry_display_label(&entry),
            entry.state
        ));
    }
    lines
}

fn system_settings_lines(snapshot: &HomeSnapshot) -> Vec<String> {
    let mut lines = Vec::new();
    lines.extend(system_shell_summary_lines(snapshot));
    let sign_out = sign_out_action(snapshot);
    lines.push(if sign_out.ready {
        say!("terminal.account_sign_out_with_signout").to_string()
    } else {
        say!("terminal.session_close_with_exit").to_string()
    });
    lines.extend(system_status_summary_lines(snapshot));
    lines
}

fn system_shell_lines(snapshot: &HomeSnapshot) -> Vec<String> {
    let active = active_shell_label(snapshot);
    let action = shell_switch_home_gui_action(snapshot);
    let mut lines = vec![
        format!(say!("terminal.active_active"), active = active),
        format!(
            say!("terminal.session_snapshot"),
            snapshot = home_cli_session_summary_label(snapshot)
        ),
        format!(
            say!("terminal.desktop_action"),
            action = system_action_state_label(&action)
        ),
        format!(
            say!("terminal.home_cli_active"),
            active = if active == "home-cli" {
                "current"
            } else {
                "available"
            }
        ),
    ];
    if action.ready {
        lines.push(say!("terminal.enter_return_to_the_graphical_home_desktop_or").to_string());
    } else if let Some(reason) = action.reason {
        lines.extend(wrap_with_label(say!("terminal.info"), &reason, 80));
    }
    lines
}

fn system_update_lines(snapshot: &HomeSnapshot) -> Vec<String> {
    vec![
        format!(
            say!("terminal.policy_snapshot"),
            snapshot = source_update_policy_label(snapshot)
        ),
        format!(
            say!("terminal.source_snapshot"),
            snapshot = source_label(snapshot)
        ),
        format!(
            say!("terminal.channel_snapshot"),
            snapshot = source_channel_label(snapshot)
        ),
        format!(say!("terminal.runtime_version"), version = snapshot.version),
        say!("terminal.apply_no_automatic_update_is_run_from_home").to_string(),
    ]
}

fn system_shell_summary_lines(snapshot: &HomeSnapshot) -> Vec<String> {
    let action = shell_switch_home_gui_action(snapshot);
    let mut lines = vec![format!(
        say!("terminal.shell_active_snapshot"),
        snapshot = active_shell_label(snapshot)
    )];
    if action.ready {
        lines.push(say!("terminal.switch_system_shell_home_gui").to_string());
    } else if let Some(reason) = action.reason {
        lines.extend(wrap_with_label(say!("terminal.switch"), &reason, 80));
    }
    lines
}

fn system_status_summary_lines(snapshot: &HomeSnapshot) -> Vec<String> {
    let mut lines = vec![
        format!(
            say!("terminal.home_snapshot"),
            snapshot = system_runtime_summary_label(snapshot)
        ),
        format!(
            say!("terminal.updates_snapshot_snapshot_2"),
            snapshot = source_brief_label(snapshot),
            snapshot_2 = source_update_policy_label(snapshot)
        ),
    ];
    if snapshot.notifications.attention_count > 0 || snapshot.notifications.unread_count > 0 {
        lines.push(format!(
            say!("terminal.inbox_attention_count_attention_unread_count"),
            attention_count = snapshot.notifications.attention_count,
            unread_count = snapshot.notifications.unread_count
        ));
    }
    lines
}

fn system_identity_lines(snapshot: &HomeSnapshot) -> Vec<String> {
    vec![
        format!(say!("terminal.user_user_2"), user = snapshot.user),
        format!(
            say!("terminal.display_snapshot"),
            snapshot = display_name(snapshot)
        ),
        format!(
            say!("terminal.shell_snapshot_2"),
            snapshot = active_shell_label(snapshot)
        ),
        format!(
            say!("terminal.session_snapshot"),
            snapshot = home_cli_session_summary_label(snapshot)
        ),
    ]
}

fn home_cli_session_summary_label(snapshot: &HomeSnapshot) -> String {
    match snapshot.session.mode.trim() {
        "browser_pty" => "browser terminal".to_string(),
        "native_terminal" => "native terminal".to_string(),
        "" => "home-cli".to_string(),
        other => other.to_string(),
    }
}

fn system_diagnostics_lines(snapshot: &HomeSnapshot) -> Vec<String> {
    vec![
        format!(
            say!("terminal.runtime_snapshot_2"),
            snapshot = runtime_state_label(snapshot)
        ),
        format!(say!("terminal.version_version"), version = snapshot.version),
        format!(
            say!("terminal.session_snapshot"),
            snapshot = home_cli_session_summary_label(snapshot)
        ),
        format!(
            say!("terminal.shell_snapshot_2"),
            snapshot = active_shell_label(snapshot)
        ),
        format!(
            say!("terminal.source_snapshot"),
            snapshot = source_brief_label(snapshot)
        ),
        format!(
            say!("terminal.inbox_attention_count_attention"),
            attention_count = snapshot.notifications.attention_count
        ),
    ]
}

#[cfg(test)]
fn compact_system_lines(snapshot: &HomeSnapshot) -> Vec<String> {
    system_settings_lines(snapshot)
}

fn active_shell_label(snapshot: &HomeSnapshot) -> String {
    snapshot
        .active_shell
        .active
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("home-cli")
        .to_string()
}

fn active_shell_candidate_launchable(snapshot: &HomeSnapshot, name: &str) -> bool {
    snapshot
        .active_shell
        .candidates
        .iter()
        .any(|candidate| candidate.name == name && candidate.launchable)
}

fn root_group_name(root: &str) -> &'static str {
    match root {
        say!("terminal.users") | "UsersAI" => say!("terminal.people"),
        say!("terminal.local") | say!("terminal.public") | "WebSpaces" => say!("terminal.spaces"),
        "AppCapsules" => say!("terminal.apps"),
        "ElastOS" => say!("terminal.system"),
        _ => say!("terminal.world"),
    }
}

fn truncate_did(did: &str) -> String {
    truncate(did, 36)
}

fn network_summary(snapshot: &HomeSnapshot) -> String {
    if !snapshot.runtime.running {
        return "home session not running yet".to_string();
    }
    if !has_people(snapshot) {
        return "this version does not connect to other Homes".to_string();
    }

    match snapshot.runtime.peer_count {
        None => "starting up".to_string(),
        Some(0) => say!("terminal.collaboration_ready_waiting_for_another").to_string(),
        Some(1) => "1 collaboration connection active".to_string(),
        Some(peers) => format!(
            say!("terminal.peers_collaboration_connections_active"),
            peers = peers
        ),
    }
}

fn identity_summary(snapshot: &HomeSnapshot) -> String {
    snapshot
        .did
        .as_deref()
        .map(truncate_did)
        .unwrap_or_else(|| "not initialized yet".to_string())
}

fn display_name(snapshot: &HomeSnapshot) -> String {
    snapshot
        .nickname
        .as_deref()
        .filter(|nick| !nick.is_empty())
        .unwrap_or(&snapshot.user)
        .to_string()
}

fn source_label(snapshot: &HomeSnapshot) -> String {
    match &snapshot.source {
        Some(source) => {
            let name = if source.name == "default" {
                "default".to_string()
            } else {
                source.name.clone()
            };
            match &source.gateway {
                Some(gateway) => {
                    let host = gateway
                        .trim_start_matches("https://")
                        .trim_start_matches("http://")
                        .trim_end_matches('/');
                    if name == host {
                        host.to_string()
                    } else {
                        format!(say!("terminal.name_via_host"), name = name, host = host)
                    }
                }
                None => name,
            }
        }
        None => "no trusted source configured".to_string(),
    }
}

fn source_brief_label(snapshot: &HomeSnapshot) -> String {
    let Some(source) = snapshot.source.as_ref() else {
        return "not configured".to_string();
    };
    let name = source.name.trim();
    let name = if name.is_empty() { "default" } else { name };
    format!("{} - {}", name, source_channel_label(snapshot))
}

fn source_channel_label(snapshot: &HomeSnapshot) -> String {
    snapshot
        .source
        .as_ref()
        .map(|source| {
            let channel = source.channel.trim();
            if channel.is_empty() {
                "stable"
            } else {
                channel
            }
        })
        .unwrap_or("not configured")
        .to_string()
}

fn source_update_policy_label(snapshot: &HomeSnapshot) -> String {
    let Some(source) = snapshot.source.as_ref() else {
        return "disabled (no trusted source)".to_string();
    };
    if snapshot.version.contains("dev") {
        return "disabled in dev builds; use explicit source/update commands".to_string();
    }
    if leaves_out(snapshot, "updates") {
        return say!("terminal.update_command").to_string();
    }
    let channel = if source.channel.trim().is_empty() {
        "stable"
    } else {
        source.channel.trim()
    };
    format!("manual updates allowed on {channel}")
}

fn section_title(title: &str, cols: usize) -> String {
    fit_line(title, cols)
}
