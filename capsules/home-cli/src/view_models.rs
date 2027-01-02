fn home_action_indices(snapshot: &HomeSnapshot) -> Vec<usize> {
    prioritized_action_indices(snapshot, HOME_ACTION_IDS)
}

fn leaves_out(snapshot: &HomeSnapshot, name: &str) -> bool {
    let catalog = snapshot.capsule_catalog.as_ref();
    (catalog.and_then(|catalog| catalog["policy"]["left_out"].as_array()))
        .is_some_and(|parts| parts.iter().any(|part| part == name))
}

/// False where the installed release leaves out chats, contacts and sharing.
fn has_people(snapshot: &HomeSnapshot) -> bool {
    !leaves_out(snapshot, "people")
}

/// Help names no command that leads to something the release leaves out.
fn offered_help(lines: Vec<String>, snapshot: &HomeSnapshot) -> Vec<String> {
    let of_people = |line: &String| {
        let command = line.split_whitespace().next();
        !has_people(snapshot) && matches!(command, Some("people" | "exits"))
    };
    if lines.first().is_some_and(of_people) {
        return vec![NO_PEOPLE_TEXT.to_string()];
    }
    lines.into_iter().filter(|line| !of_people(line)).collect()
}

fn people_actions(snapshot: &HomeSnapshot) -> Vec<PeopleAction> {
    let mut actions = Vec::new();
    for contact in &snapshot.people.contacts {
        let name = people_contact_display_name(contact, say!("terminal.person"));
        if people_contact_conversation(contact).is_some() && !contact.contact_id.trim().is_empty() {
            actions.push(PeopleAction {
                id: format!("people-message:{}", contact.contact_id),
                label: format!(say!("terminal.chat_with_name"), name = name),
                description: format!(
                    say!("terminal.open_chat_for_name_through_the_runtime_people"),
                    name = name
                ),
                command: format!("people message {}", contact.contact_id),
                ready: true,
                reason: None,
            });
        }
        if !contact.contact_id.trim().is_empty() {
            actions.push(PeopleAction {
                id: format!("people-remove-contact:{}", contact.contact_id),
                label: format!(say!("terminal.remove_name"), name = name),
                description: say!("terminal.remove_this_person_from_people_through_the")
                    .to_string(),
                command: format!("people remove {}", contact.contact_id),
                ready: true,
                reason: None,
            });
        }
    }
    actions
}

fn selected_people_action(snapshot: &HomeSnapshot, selected: usize) -> Option<PeopleAction> {
    let actions = people_actions(snapshot);
    actions
        .get(selected.min(actions.len().saturating_sub(1)))
        .cloned()
}

fn system_actions(snapshot: &HomeSnapshot) -> Vec<SystemAction> {
    vec![
        shell_switch_home_gui_action(snapshot),
        sign_out_action(snapshot),
    ]
}

const DESKTOP_SWITCH: &str = "shell-switch:home-desk";

fn desktop_launchable(snapshot: &HomeSnapshot) -> bool {
    active_shell_candidate_launchable(snapshot, "home-desk")
        || active_shell_candidate_launchable(snapshot, "home-gui")
}

fn shell_switch_home_gui_action(snapshot: &HomeSnapshot) -> SystemAction {
    let active = active_shell_label(snapshot);
    let mode = snapshot.session.mode.trim();
    let (ready, reason) = if matches!(active.as_str(), "home-desk" | "home-gui" | "home") {
        (
            false,
            Some(say!("terminal.desktop_is_already_active").to_string()),
        )
    } else if mode != "browser_pty" {
        (
            false,
            Some("native terminal has no browser root shell to switch".to_string()),
        )
    } else if !desktop_launchable(snapshot) {
        (
            false,
            Some(say!("terminal.desktop_is_not_available").to_string()),
        )
    } else {
        (true, None)
    };

    SystemAction {
        id: DESKTOP_SWITCH.to_string(),
        label: say!("terminal.return_to_home_desktop").to_string(),
        description: say!("terminal.switch_the_active_home_shell_back_to_the").to_string(),
        command: "system shell home-desk".to_string(),
        ready,
        reason,
    }
}

fn sign_out_action(snapshot: &HomeSnapshot) -> SystemAction {
    let browser_session = snapshot.session.mode.trim() == "browser_pty";
    SystemAction {
        id: "auth-sign-out".to_string(),
        label: say!("terminal.sign_out").to_string(),
        description: say!("terminal.end_this_browser_home_session").to_string(),
        command: "signout".to_string(),
        ready: browser_session,
        reason: (!browser_session)
            .then(|| say!("terminal.use_exit_to_close_native_home_cli").to_string()),
    }
}

fn system_action_state_label(action: &SystemAction) -> &'static str {
    if action.ready {
        "ready"
    } else if action
        .reason
        .as_deref()
        .is_some_and(|reason| reason.contains("already active"))
    {
        "current"
    } else {
        "unavailable"
    }
}

fn selected_system_action(snapshot: &HomeSnapshot, selected: usize) -> Option<SystemAction> {
    let actions = system_actions(snapshot);
    actions
        .get(selected.min(actions.len().saturating_sub(1)))
        .cloned()
}

/// The direct Chat conversation of a contact that can be messaged.
fn people_contact_conversation(contact: &PeopleContactStatus) -> Option<&str> {
    if !contact.can_message {
        return None;
    }
    contact
        .conversation_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

fn people_contact_id_for_reference(snapshot: &HomeSnapshot, contact_ref: &str) -> Option<String> {
    let needle = people_contact_lookup_key(contact_ref);
    if needle.is_empty() {
        return None;
    }
    snapshot
        .people
        .contacts
        .iter()
        .find(|contact| people_contact_reference_matches(contact, &needle))
        .and_then(|contact| {
            let contact_id = contact.contact_id.trim();
            if contact_id.is_empty() {
                None
            } else {
                Some(contact_id.to_string())
            }
        })
}

fn people_contact_reference_matches(contact: &PeopleContactStatus, needle: &str) -> bool {
    let matches = |value: &str| {
        let key = people_contact_lookup_key(value);
        !key.is_empty() && key == needle
    };
    matches(&contact.contact_id)
        || matches(&people_contact_display_name(contact, ""))
        || contact.handle.as_deref().is_some_and(matches)
        || contact.device_label.as_deref().is_some_and(matches)
        || contact.profile_card.as_ref().is_some_and(|profile| {
            matches(&profile.display_name) || profile.handle.as_deref().is_some_and(matches)
        })
}

fn people_contact_lookup_key(value: &str) -> String {
    let value = value.trim();
    value.strip_prefix('@').unwrap_or(value).to_lowercase()
}

fn people_contact_display_name(contact: &PeopleContactStatus, fallback: &str) -> String {
    let profile = contact.profile_card.as_ref();
    let display_name = profile
        .map(|profile| profile.display_name.as_str())
        .unwrap_or("")
        .trim();
    if !display_name.is_empty() && display_name != say!("terminal.elastos_user") {
        return display_name.to_string();
    }
    let direct = contact.display_name.trim();
    if !direct.is_empty() && direct != say!("terminal.elastos_user") {
        return direct.to_string();
    }
    profile
        .and_then(|profile| profile.handle.as_deref())
        .or(contact.handle.as_deref())
        .or(contact.device_label.as_deref())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(fallback)
        .to_string()
}

fn notification_entries(snapshot: &HomeSnapshot) -> &[NotificationEntryStatus] {
    &snapshot.notifications.entries
}

fn notification_indices(snapshot: &HomeSnapshot) -> Vec<usize> {
    (0..notification_entries(snapshot).len()).collect()
}

fn quick_launch_action_indices(snapshot: &HomeSnapshot) -> Vec<usize> {
    home_action_indices(snapshot)
}

fn prioritized_action_indices(snapshot: &HomeSnapshot, ids: &[&str]) -> Vec<usize> {
    let mut indices = Vec::new();
    for id in ids {
        if let Some(idx) = snapshot.actions.iter().position(|action| action.id == *id) {
            if snapshot.actions[idx].ready && !indices.contains(&idx) {
                indices.push(idx);
            }
        }
    }
    indices
}

fn selected_action<'a>(
    snapshot: &'a HomeSnapshot,
    indices: &[usize],
    selected: usize,
) -> Option<&'a ActionInfo> {
    let idx = indices.get(selected.min(indices.len().saturating_sub(1)))?;
    snapshot.actions.get(*idx)
}

fn selected_notification(
    snapshot: &HomeSnapshot,
    selected: usize,
) -> Option<&NotificationEntryStatus> {
    let entries = notification_entries(snapshot);
    entries.get(selected.min(entries.len().saturating_sub(1)))
}

fn selected_notification_read_action(snapshot: &HomeSnapshot, selected: usize) -> Option<String> {
    let entry = selected_notification(snapshot, selected)?;
    Some(format!("notification-read:{}", entry.id))
}

fn selected_notification_dismiss_action(
    snapshot: &HomeSnapshot,
    selected: usize,
) -> Option<String> {
    let entry = selected_notification(snapshot, selected)?;
    Some(format!("notification-dismiss:{}", entry.id))
}

fn selected_notification_action(snapshot: &HomeSnapshot, selected: usize) -> Option<ActionInfo> {
    let entry = selected_notification(snapshot, selected)?;
    let action_ref = entry.action_ref.as_ref()?;
    let action_id = action_ref.action_id.trim();
    if let Some(action) = action_by_id(snapshot, action_id) {
        return Some(action.clone());
    }
    inbox_review_handoff_action(snapshot, entry, action_ref)
}

fn inbox_review_handoff_action(
    snapshot: &HomeSnapshot,
    entry: &NotificationEntryStatus,
    action_ref: &NotificationActionRefStatus,
) -> Option<ActionInfo> {
    if !notification_action_uses_inbox_review(action_ref.action_id.trim()) {
        return None;
    }
    let notification_id = entry.id.trim();
    if notification_id.is_empty() {
        return None;
    }
    let ready = snapshot.session.mode.trim() == "browser_pty"
        && desktop_launchable(snapshot)
        && snapshot
            .targets
            .iter()
            .any(|target| target.target == INBOX_TARGET_ID && target.target_kind == "app");
    Some(ActionInfo {
        id: format!("{INBOX_NOTIFICATION_HANDOFF_ACTION_PREFIX}{notification_id}"),
        label: say!("terminal.open_inbox_on_desktop").to_string(),
        description: say!("terminal.open_inbox_on_the_home_desktop_to_review_this").to_string(),
        command: "home: open Inbox".to_string(),
        ready,
        reason: (!ready)
            .then(|| say!("terminal.open_inbox_on_the_desktop_to_answer_this").to_string()),
    })
}

fn notification_action_uses_inbox_review(action_id: &str) -> bool {
    [
        "app-update-load:",
        "app-update-approve:",
        "contact-accept-request:",
        "wallet-approve-request:",
        "wallet-review-request:",
        "capability-approve-request:",
        "inspect-approve-request:",
        "agent-plan-approve-request:",
        "wallet-price-http-approve:",
        "chat-open-direct:",
        "service-approve-request:",
        "service-deny-request:",
    ]
    .iter()
    .any(|prefix| action_id.starts_with(prefix))
}

fn selected_app_action(snapshot: &HomeSnapshot, selected: usize) -> Option<&ActionInfo> {
    let entries = app_entries(snapshot);
    let entry = entries.get(selected.min(entries.len().saturating_sub(1)))?;
    let action_id = entry.action_id.as_deref()?;
    action_by_id(snapshot, action_id)
}

fn action_by_id<'a>(snapshot: &'a HomeSnapshot, id: &str) -> Option<&'a ActionInfo> {
    snapshot.actions.iter().find(|action| action.id == id)
}

fn action_state_label(action: Option<&ActionInfo>) -> String {
    match action {
        Some(action) if action.ready => "ready".to_string(),
        Some(action) => format!(
            "blocked ({})",
            action.reason.as_deref().unwrap_or("setup needed")
        ),
        None => "not available".to_string(),
    }
}

fn render_home_actions(
    snapshot: &HomeSnapshot,
    indices: &[usize],
    selected: usize,
    width: usize,
) -> Vec<String> {
    let mut lines = Vec::new();
    for (slot, action_idx) in indices.iter().take(5).enumerate() {
        let action = &snapshot.actions[*action_idx];
        let state = home_action_state(action);
        let summary = home_action_summary(action);
        let label = action_display_label(action);
        lines.push(format!(
            "{} {} {} [{}]  {}",
            selected_marker(slot == selected),
            slot + 1,
            label,
            state,
            truncate(summary, width.saturating_sub(label.len() + 18).max(16))
        ));
        if let Some(reason) = &action.reason {
            lines.push(format!(
                "    setup: {}",
                truncate(reason, width.saturating_sub(11).max(16))
            ));
        }
    }
    lines
}

fn home_action_state(action: &ActionInfo) -> &'static str {
    if action.ready {
        "ready"
    } else {
        "setup"
    }
}

fn home_action_summary(action: &ActionInfo) -> &str {
    match action.id.as_str() {
        "room-approve" => say!("terminal.approve_the_next_pending_chat_web_guest"),
        "room-deny" => say!("terminal.deny_the_next_pending_chat_web_guest_request"),
        "room-revoke-all" => say!("terminal.disconnect_active_chat_web_guest_sessions"),
        _ => action.description.as_str(),
    }
}

fn action_display_label(action: &ActionInfo) -> &str {
    match action.id.as_str() {
        "room-approve" => say!("terminal.approve_access"),
        "room-deny" => say!("terminal.deny_access"),
        "room-revoke-all" => say!("terminal.disconnect_browsers"),
        _ => action.label.as_str(),
    }
}

fn current_notice<'a>(state: &'a TuiState, snapshot: &'a HomeSnapshot) -> Option<&'a str> {
    state.notice.as_deref().or(snapshot.notice.as_deref())
}

fn alerts_lines(snapshot: &HomeSnapshot, width: usize, notice: Option<&str>) -> Vec<String> {
    let mut alerts = Vec::new();
    let notice = notice.unwrap_or("").trim().to_string();
    if !notice.is_empty() {
        alerts.push(notice.clone());
    }
    if snapshot.did.is_none() {
        alerts.push(say!("terminal.identity_is_not_initialized_yet_run_elastos").to_string());
    }
    for entry in snapshot.notifications.entries.iter().take(3) {
        alerts.push(entry.body.clone());
    }
    if snapshot.notifications.entries.len() > 3 {
        alerts.push(format!(
            say!("terminal.entries_more_inbox_notification_s_waiting"),
            entries = snapshot.notifications.entries.len() - 3
        ));
    }
    if snapshot.room.active_session_count > 0 {
        alerts.push(format!(
            say!("terminal.chat_has_active_session_count_active_web"),
            active_session_count = snapshot.room.active_session_count,
            active_participants = format_room_participants(&snapshot.room.active_participants)
        ));
    }
    if snapshot.source.is_none() {
        alerts.push(say!("terminal.no_trusted_release_source_is_configured_yet").to_string());
    }
    alerts
        .into_iter()
        .filter(|item| item.trim() == notice || !notice_covers_alert(&notice, item))
        .flat_map(|item| wrap_text(&item, width))
        .collect()
}

fn home_next_step(snapshot: &HomeSnapshot, notice: Option<&str>) -> Option<String> {
    if notice.is_some_and(|value| !value.trim().is_empty()) {
        return None;
    }
    if snapshot.did.is_none() {
        return Some(say!("terminal.run_elastos_setup_to_create_the_local_did").to_string());
    }
    if snapshot.notifications.attention_count > 0 || !snapshot.notifications.entries.is_empty() {
        return Some(say!("terminal.open_inbox_to_handle_the_waiting_item").to_string());
    }
    if let Some(action) = first_blocked_home_action(snapshot) {
        return Some(format!(
            "{}: {}",
            action_display_label(action),
            action.reason.as_deref().unwrap_or("setup needed")
        ));
    }
    if snapshot.room.active_session_count > 0 {
        return Some(say!("terminal.use_disconnect_browsers_when_the_shared_chat").to_string());
    }
    if quick_launch_action_indices(snapshot).is_empty() {
        return Some(if has_people(snapshot) {
            say!("terminal.use_tab_to_choose_inbox_people_apps_or_system").to_string()
        } else {
            say!("terminal.use_tab_to_choose_inbox_apps_or_system").to_string()
        });
    }
    Some(say!("terminal.press_enter_for_the_selected_action_or_tab_to").to_string())
}

fn first_blocked_home_action(snapshot: &HomeSnapshot) -> Option<&ActionInfo> {
    HOME_ACTION_IDS.iter().find_map(|id| {
        snapshot
            .actions
            .iter()
            .find(|action| action.id == *id && !action.ready)
    })
}

fn notice_covers_alert(notice: &str, alert: &str) -> bool {
    if notice.is_empty() {
        return false;
    }

    let notice = notice.trim();
    let alert = alert.trim();

    notice == alert || notice.starts_with(alert) || alert.starts_with(notice)
}

fn format_room_participants(participants: &[RoomParticipantStatus]) -> String {
    if participants.is_empty() {
        return "browser room active".to_string();
    }
    participants
        .iter()
        .take(3)
        .map(|participant| {
            format!(
                say!("terminal.display_name_on_device_label"),
                display_name = participant.display_name,
                device_label = participant.device_label
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn runtime_state_label(snapshot: &HomeSnapshot) -> String {
    if !snapshot.runtime.running {
        return "offline".to_string();
    }
    snapshot
        .runtime
        .kind
        .clone()
        .unwrap_or_else(|| "running".to_string())
}

fn system_runtime_summary_label(snapshot: &HomeSnapshot) -> &'static str {
    if snapshot.runtime.running {
        "ready"
    } else {
        "offline"
    }
}

fn should_render_notice(notice: &str) -> bool {
    let trimmed = notice.trim();
    !trimmed.is_empty()
        && trimmed != say!("terminal.home_is_live_launch_an_app_and_you_return")
        && trimmed != say!("terminal.snapshot_refreshed_from_live_local_state")
        && !trimmed.starts_with("Returned home from ")
}

fn space_detail_lines(root: &RootStatus, width: usize) -> Vec<String> {
    let mut details = vec![
        format!(
            say!("terminal.group_name"),
            name = root_group_name(&root.name)
        ),
        format!(say!("terminal.kind_kind"), kind = root.kind),
        format!(say!("terminal.uri_uri"), uri = root.uri),
        format!(
            say!("terminal.exists_exists"),
            exists = if root.exists { "yes" } else { "no" }
        ),
    ];
    if let Some(path) = &root.path {
        details.push(format!(say!("terminal.path_path"), path = path));
    }
    details.extend(wrap_with_label(
        say!("terminal.meaning"),
        &root.description,
        width,
    ));
    details.extend(wrap_with_label(
        say!("terminal.example"),
        &root.example,
        width,
    ));
    match root.name.as_str() {
        say!("terminal.local") => {
            details.extend(wrap_with_label(
                say!("terminal.commands"),
                say!("terminal.use_local_for_temporary_working_state_session"),
                width,
            ));
        }
        "WebSpaces" => {
            details.extend(wrap_with_label(
                say!("terminal.commands"),
                "elastos webspace ... resolves named monikers into dynamic typed handles.",
                width,
            ));
        }
        _ => {}
    }
    details
}

fn app_entries(snapshot: &HomeSnapshot) -> Vec<AppEntry> {
    home_visible_targets(snapshot)
        .into_iter()
        .map(|target| {
            let action_id = app_target_action_id(snapshot, &target);
            let action = action_id
                .as_deref()
                .and_then(|id| action_by_id(snapshot, id));
            let active = app_target_active(snapshot, &target);
            let state = app_target_state(&target, action, active);
            AppEntry {
                name: target.target.clone(),
                action_id,
                label: canonical_target_title(&target.target, &target.title),
                category: app_target_category(&target),
                description: if target.description.trim().is_empty() {
                    format!(say!("terminal.home_target_target"), target = target.target)
                } else {
                    target.description.clone()
                },
                command: app_target_command(&target, action),
                state,
                viewer: target.viewer.clone(),
                viewer_title: target.viewer_title.clone(),
                is_control: false,
            }
        })
        .collect()
}

fn home_visible_targets(snapshot: &HomeSnapshot) -> Vec<HomeTargetStatus> {
    let mut targets = Vec::new();
    let mut seen = BTreeSet::new();
    for target in &snapshot.targets {
        if target.role == "shell" || target.target.trim().is_empty() {
            continue;
        }
        if !seen.insert(target.target.clone()) {
            continue;
        }
        targets.push(target.clone());
    }
    targets.sort_by_key(|target| usize::from(target.target_kind == "object"));
    targets
}

fn canonical_target_title(target: &str, title: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        target.to_string()
    } else {
        title.to_string()
    }
}

fn app_target_action_id(snapshot: &HomeSnapshot, target: &HomeTargetStatus) -> Option<String> {
    let target_id = target.target.as_str();
    let explicit_open = format!("open-gui:{target_id}");
    action_by_id(snapshot, &explicit_open).map(|_| explicit_open)
}

fn app_target_active(snapshot: &HomeSnapshot, target: &HomeTargetStatus) -> bool {
    snapshot.runtime.running_capsules.iter().any(|item| {
        item == &target.target
            || item.starts_with(&format!("{} ", target.target))
            || item.starts_with(&format!("{}(", target.target))
    })
}

fn app_target_state(
    target: &HomeTargetStatus,
    action: Option<&ActionInfo>,
    active: bool,
) -> String {
    if active {
        return "active".to_string();
    }
    if let Some(action) = action {
        return if action.ready { "ready" } else { "setup" }.to_string();
    }
    if target.target_kind == "object" {
        "read-only".to_string()
    } else {
        "gui-only".to_string()
    }
}

fn app_target_category(target: &HomeTargetStatus) -> &'static str {
    if target.target_kind == "object" {
        say!("terminal.library")
    } else {
        say!("terminal.apps")
    }
}

fn app_target_command(target: &HomeTargetStatus, action: Option<&ActionInfo>) -> String {
    if let Some(action) = action {
        return action.command.clone();
    }
    match target.target.as_str() {
        PEOPLE_TARGET_ID => say!("terminal.use_the_people_tab_in_home_cli").to_string(),
        "system" => say!("terminal.use_the_system_tab_in_home_cli").to_string(),
        _ => say!("terminal.open_from_desktop_or_use_an_explicit_approved").to_string(),
    }
}

#[cfg(test)]
fn chat_room_app_entry(snapshot: &HomeSnapshot) -> Option<AppEntry> {
    if snapshot.room.room_slug.is_empty()
        && snapshot.room.pending_count == 0
        && snapshot.room.active_session_count == 0
        && snapshot.room.member_count == 0
        && snapshot.room.local_runtime_role.is_none()
    {
        return None;
    }

    let state = if snapshot.room.pending_count > 0 {
        "attention"
    } else if snapshot.room.active_session_count > 0 {
        "active"
    } else if !snapshot.room.browser_access_allowed {
        "restricted"
    } else if snapshot.room.member_count > 0 || snapshot.room.local_runtime_role.is_some() {
        "ready"
    } else {
        "idle"
    };

    Some(AppEntry {
        name: "chat-room".to_string(),
        action_id: Some("chat-room".to_string()),
        label: "Shared Conversation".to_string(),
        category: "Communication",
        description:
            "Chat with other ElastOS users and approved web guests, with attachments opening as ElastOS documents."
                .to_string(),
        command: "Conversation access stays local to this Home.".to_string(),
        state: state.to_string(),
        viewer: None,
        viewer_title: None,
        is_control: false,
    })
}

fn room_control_entries(snapshot: &HomeSnapshot) -> Vec<AppEntry> {
    let mut entries = Vec::new();
    for action in &snapshot.actions {
        let is_room_control = action.id.starts_with("room-approve-request:")
            || action.id.starts_with("room-deny-request:")
            || action.id.starts_with("room-revoke-session:")
            || matches!(
                action.id.as_str(),
                "room-policy-toggle-guests"
                    | "room-policy-toggle-members"
                    | "room-policy-toggle-member-hosts"
            );
        if !is_room_control {
            continue;
        }
        entries.push(AppEntry {
            name: "chat-room".to_string(),
            action_id: Some(action.id.clone()),
            label: action.label.clone(),
            category: say!("terminal.communication"),
            description: action.description.clone(),
            command: action.command.clone(),
            state: if action.ready {
                "ready".to_string()
            } else {
                "blocked".to_string()
            },
            viewer: None,
            viewer_title: None,
            is_control: true,
        });
    }
    entries
}

fn chat_room_app_detail_lines(
    snapshot: &HomeSnapshot,
    entry: &AppEntry,
    width: usize,
) -> Vec<String> {
    let mut details = vec![
        format!(say!("terminal.surface_name"), name = entry.name),
        format!(say!("terminal.state_state"), state = entry.state),
        format!(
            say!("terminal.category_category"),
            category = entry.category
        ),
    ];
    details.extend(wrap_with_label(
        say!("terminal.what_it_does"),
        &entry.description,
        width,
    ));

    if !snapshot.room.title.is_empty() {
        details.push(format!(
            say!("terminal.title_title"),
            title = snapshot.room.title
        ));
    }
    if !snapshot.room.room_slug.is_empty() {
        details.push(format!(
            say!("terminal.channel_room_slug"),
            room_slug = snapshot.room.room_slug
        ));
    }
    if let Some(role) = snapshot.room.local_runtime_role.as_deref() {
        details.push(format!(
            say!("terminal.access_role"),
            role = conversation_role_label(role)
        ));
    } else {
        details.push(say!("terminal.access_this_device_is_not_connected_to_this").to_string());
    }
    details.push(format!(
        say!("terminal.people_member_count_trusted_admin_count"),
        member_count = snapshot.room.member_count,
        admin_count = snapshot.room.admin_count,
        active_member_count = snapshot.room.active_member_count
    ));
    details.push(format!(
        say!("terminal.key_epoch_current_key_epoch"),
        current_key_epoch = snapshot.room.current_key_epoch
    ));
    details.push(format!(
        say!("terminal.web_guests_allow_guest_invites"),
        allow_guest_invites = if snapshot.room.allow_guest_invites {
            "public join requests enabled"
        } else {
            "public join requests disabled"
        }
    ));
    details.push(format!(
        say!("terminal.elastos_allow_member_invites"),
        allow_member_invites = if snapshot.room.allow_member_invites {
            "user invites enabled"
        } else {
            "user invites disabled"
        }
    ));
    details.push(format!(
        say!("terminal.approvals_allow_members_to_host_guests"),
        allow_members_to_host_guests = if snapshot.room.allow_members_to_host_guests {
            "trusted users may approve web guests"
        } else {
            "conversation managers approve web guests"
        }
    ));
    if let Some(url) = snapshot.room.canonical_hosted_guest_url.as_deref() {
        details.push(format!(
            say!("terminal.public_url_width"),
            width = truncate(url, width.saturating_sub(12).max(28))
        ));
    }
    if let Some(url) = snapshot.room.ephemeral_hosted_guest_url.as_deref() {
        details.push(format!(
            say!("terminal.quick_url_width"),
            width = truncate(url, width.saturating_sub(12).max(28))
        ));
    }
    if snapshot.room.pending_invite_count > 0 {
        details.push(format!(
            say!("terminal.invites_pending_invite_count_pending"),
            pending_invite_count = snapshot.room.pending_invite_count
        ));
    } else {
        details.push(say!("terminal.invites_no_elastos_user_invites_pending").to_string());
    }
    if snapshot.room.member_count == 0 {
        details.push(say!("terminal.people_no_trusted_elastos_users_yet").to_string());
    } else {
        details.push(format!(
            say!("terminal.people_member_count_trusted_participant_s"),
            member_count = snapshot.room.member_count
        ));
    }

    if !snapshot.room.browser_access_allowed {
        if let Some(reason) = snapshot.room.browser_access_block_reason.as_deref() {
            details.extend(wrap_with_label(say!("terminal.web_link"), reason, width));
        } else {
            details.push(say!("terminal.web_link_access_blocked_on_this_device").to_string());
        }
    } else {
        details.push(say!("terminal.web_link_access_allowed_from_this_device").to_string());
    }

    if snapshot.room.pending_requests.is_empty() {
        details.push(say!("terminal.pending_no_web_guest_join_requests").to_string());
    } else {
        details.push(format!(
            say!("terminal.pending_pending_requests_web_guest_request_s"),
            pending_requests = snapshot.room.pending_requests.len()
        ));
        for request in snapshot.room.pending_requests.iter().take(3) {
            details.push(format!(
                say!("terminal.request_display_name_on_device_label"),
                display_name = request.display_name,
                device_label = request.device_label
            ));
        }
    }

    if snapshot.room.active_sessions.is_empty() {
        details.push(say!("terminal.web_guests_no_active_web_guest_sessions").to_string());
    } else {
        details.push(format!(
            say!("terminal.web_guests_active_sessions_active_session_s"),
            active_sessions = snapshot.room.active_sessions.len()
        ));
        for session in snapshot.room.active_sessions.iter().take(3) {
            details.push(format!(
                say!("terminal.web_guest_display_name_on_device_label"),
                display_name = session.display_name,
                device_label = session.device_label
            ));
        }
    }

    let available_controls = room_control_entries(snapshot);
    if available_controls.is_empty() {
        details.push(say!("terminal.control_no_conversation_actions_are_waiting").to_string());
    } else {
        details.push(format!(
            say!("terminal.control_available_controls_targeted"),
            available_controls = available_controls.len()
        ));
        for control in available_controls.iter().take(3) {
            details.push(format!(say!("terminal.next_label"), label = control.label));
        }
    }
    details
}

fn render_app_list(entries: &[AppEntry], selected: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut last_category = "";
    for (idx, entry) in entries.iter().enumerate() {
        if entry.category != last_category {
            lines.push(format!("{}:", entry.category));
            last_category = entry.category;
        }
        lines.push(format!(
            "{} {} [{}]",
            selected_marker(idx == selected),
            if entry.is_control {
                format!("  {}", entry.label)
            } else {
                app_entry_display_label(entry)
            },
            entry.state
        ));
    }
    lines
}

fn app_entry_display_label(entry: &AppEntry) -> String {
    match app_entry_viewer_label(entry) {
        Some(viewer) if !viewer.trim().is_empty() => format!("{} -> {}", entry.label, viewer),
        _ => entry.label.clone(),
    }
}

fn app_entry_viewer_label(entry: &AppEntry) -> Option<&str> {
    entry
        .viewer_title
        .as_deref()
        .or(entry.viewer.as_deref())
        .filter(|viewer| !viewer.trim().is_empty())
}

#[cfg(test)]
mod tests;
