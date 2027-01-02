use super::*;

pub(in crate::api::gateway) fn home_state(data_dir: &std::path::Path) -> HomeState {
    home_state_with_engine(data_dir, false)
}

pub(in crate::api::gateway) fn home_state_with_engine(
    data_dir: &std::path::Path,
    engine_running: bool,
) -> HomeState {
    home_state_of(data_dir, engine_running, true)
}

/// What Home's news look at: [`home_state_with_engine`] without the website
/// and the addresses for guests, which no news carries.
pub(in crate::api::gateway) fn home_state_for_news(
    data_dir: &std::path::Path,
    engine_running: bool,
) -> HomeState {
    home_state_of(data_dir, engine_running, false)
}

fn home_state_of(data_dir: &std::path::Path, engine_running: bool, whole: bool) -> HomeState {
    let site = match whole {
        true => home_site_summary(data_dir),
        false => HomeSiteSummary::default(),
    };

    let identity = room_service_runtime_identity_profile(data_dir);
    let mut room_summary = crate::room_service::load_summary(data_dir).unwrap_or_default();
    if whole {
        if let Ok(hosted) = crate::browser_app_hosts::load_browser_app_hosted_endpoint(
            data_dir,
            crate::room_service::room_slug(),
        ) {
            room_summary.canonical_hosted_guest_url = hosted.canonical_url;
            room_summary.ephemeral_hosted_guest_url = hosted.ephemeral_url;
        }
    }
    if let Ok(access) = crate::room_service::local_runtime_access(data_dir, identity.did.as_deref())
    {
        apply_room_access(&mut room_summary, access);
    }
    let people = home_people_summary(data_dir, &room_summary, identity.did.as_deref());
    let services = home_services_summary(data_dir, &room_summary, &people, engine_running);
    let mut notifications = crate::notifications::load_summary(data_dir).unwrap_or_default();
    // Legacy hosted-route prompts in the store are superseded by the owner's
    // private decisions (gateway_inbox::owner_hosted_routes).
    notifications.entries.retain(|entry| {
        !entry
            .action_ref
            .as_ref()
            .is_some_and(|action| action.action_id.starts_with("model-egress-approve:"))
    });
    notifications.unread_count = notifications
        .entries
        .iter()
        .filter(|entry| !entry.read)
        .count();
    notifications.attention_count = notifications
        .entries
        .iter()
        .filter(|entry| entry.severity == crate::notifications::NotificationSeverity::Attention)
        .count();

    HomeState {
        site,
        room: home_room_summary(room_summary),
        people,
        services,
        notifications: home_notifications_summary(notifications),
    }
}

#[cfg(test)]
pub(in crate::api::gateway) static SITE_READS: std::sync::Mutex<Vec<std::path::PathBuf>> =
    std::sync::Mutex::new(Vec::new());

fn home_site_summary(data_dir: &std::path::Path) -> HomeSiteSummary {
    #[cfg(test)]
    SITE_READS.lock().unwrap().push(data_dir.to_path_buf());
    let site_root = my_website_root_path(data_dir);
    let active_head = std::fs::read(edge_site_head_path(data_dir, MY_WEBSITE_URI))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<SiteHeadEnvelope>(&bytes).ok());
    let release_count = std::fs::read_dir(publisher_site_releases_dir(data_dir, MY_WEBSITE_URI))
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().and_then(|ext| ext.to_str()) == Some("json"))
        .count();

    HomeSiteSummary {
        staged: site_root.join("index.html").exists(),
        root_uri: MY_WEBSITE_URI.to_string(),
        path: site_root.display().to_string(),
        active_release: active_head
            .as_ref()
            .and_then(|head| head.payload.release_name.clone()),
        active_channel: active_head
            .as_ref()
            .and_then(|head| head.payload.channel_name.clone()),
        active_bundle_cid: active_head
            .as_ref()
            .and_then(|head| head.payload.bundle_cid.clone()),
        release_count,
    }
}

fn home_room_summary(summary: crate::room_service::RoomSummary) -> HomeRoomSummary {
    HomeRoomSummary {
        latest_seq: summary.latest_seq,
        room_slug: summary.room_slug,
        title: summary.room_control.title,
        member_count: summary.room_control.member_count,
        active_member_count: summary.room_control.active_member_count,
        pending_count: summary.pending_count,
        active_session_count: summary.active_session_count,
        latest_request_name: summary.latest_request_name,
        latest_request_device: summary.latest_request_device,
        local_runtime_did: summary.local_runtime_did,
        local_runtime_role: summary.local_runtime_role.map(home_room_role_label),
        canonical_hosted_guest_url: summary.canonical_hosted_guest_url,
        ephemeral_hosted_guest_url: summary.ephemeral_hosted_guest_url,
        browser_access_allowed: summary.browser_access_allowed,
        browser_access_block_reason: summary.browser_access_block_reason,
        pending_requests: summary
            .pending_requests
            .into_iter()
            .map(|request| HomePendingRequestSummary {
                request_id: request.request_id,
                display_name: request.display_name,
                device_label: request.device_label,
                requested_at: request.requested_at,
            })
            .collect(),
        active_sessions: summary
            .active_sessions
            .into_iter()
            .map(|session| HomeActiveSessionSummary {
                display_name: session.display_name,
                device_label: session.device_label,
                approved_at: session.approved_at,
                last_seen_at: session.last_seen_at,
            })
            .collect(),
    }
}

fn home_people_summary(
    data_dir: &std::path::Path,
    summary: &crate::room_service::RoomSummary,
    local_did: Option<&str>,
) -> HomePeopleSummary {
    let active_by_member = summary
        .active_participants
        .iter()
        .filter_map(|participant| {
            participant
                .member_did
                .as_deref()
                .map(|member_did| (member_did.to_string(), participant))
        })
        .collect::<BTreeMap<_, _>>();
    let members = &summary.room_control.members;
    let here = match members.is_empty() {
        true => Default::default(),
        false => crate::room_service::profiles_here(data_dir),
    };
    let mut contacts = members
        .iter()
        .filter(|member| {
            !here.contains(&member.member_did) && local_did != Some(member.member_did.as_str())
        })
        .map(|member| {
            let active = active_by_member.get(&member.member_did);
            let profile_card = member
                .profile_card
                .clone()
                .map(home_profile_card_from_room_profile);
            // A conversation member is named by its signed profile card or is
            // explicitly unverified. Session self-claims and invented role
            // names are not identity sources.
            let display_name = profile_card
                .as_ref()
                .map(|card| card.display_name.clone())
                .unwrap_or_else(|| HOME_PEOPLE_UNVERIFIED_MEMBER_NAME.to_string());
            HomePeopleContactSummary {
                contact_id: home_people_contact_id(&member.member_did),
                remote_profile_did: profile_card.as_ref().map(|card| card.profile_id.clone()),
                added_at: member.added_at,
                conversation_id: None,
                display_name,
                handle: profile_card.as_ref().and_then(|card| card.handle.clone()),
                relationship: "conversation".to_string(),
                can_message: true,
                device_label: active.map(|participant| participant.device_label.clone()),
                profile_card,
                last_seen_at: active.map(|participant| participant.last_seen_at),
                // Room membership rows have no presence basis of their own; a
                // room participant with an active session is the signal here.
                reachable: None,
                delivery_detail: None,
            }
        })
        .collect::<Vec<_>>();
    contacts.sort_by(|left, right| {
        left.display_name
            .to_lowercase()
            .cmp(&right.display_name.to_lowercase())
            .then_with(|| left.contact_id.cmp(&right.contact_id))
    });
    let service_offers = contacts
        .iter()
        .flat_map(home_service_offers_for_people_contact)
        .collect::<Vec<_>>();
    HomePeopleSummary {
        contact_count: contacts.len(),
        service_offer_count: service_offers.len(),
        contacts,
        service_offers,
        ..HomePeopleSummary::default()
    }
}

pub(in crate::api::gateway) fn home_service_offers_for_people_contact(
    contact: &HomePeopleContactSummary,
) -> Vec<HomeServiceOfferSummary> {
    let mut offers = Vec::new();
    if contact.can_message {
        offers.push(HomeServiceOfferSummary {
            schema: "elastos.service.offer/v1".to_string(),
            offer_id: format!("offer:{}:conversation", contact.contact_id),
            service_uri: "elastos://peer/conversation".to_string(),
            service_kind: "conversation".to_string(),
            display_name: format!(say!("server.chat_with_display_name"), display_name = contact.display_name),
            provider_uri: Some("elastos://carrier/conversation".to_string()),
            provider_label: say!("server.conversation_provider").to_string(),
            policy_summary: say!("server.enabled_for_this_accepted_contact_runtime").to_string(),
            status: "enabled".to_string(),
            enabled: true,
            grant_required: false,
            grant_scope: "chat_room_contact".to_string(),
            capsule_contract: "chat-room -> Home launch grant -> room.access -> conversation provider".to_string(),
            source: "people_contact".to_string(),
            share_enabled: None,
            runtime_contract: None,
            contact_id: Some(contact.contact_id.clone()),
            capsule_hint: Some(CHAT_ROOM_CAPSULE_ID.to_string()),
            route: Some(format!("/apps/{CHAT_ROOM_CAPSULE_ID}/")),
        });
    }
    offers.push(HomeServiceOfferSummary {
        schema: "elastos.service.offer/v1".to_string(),
        offer_id: super::gateway_home_system::home_services_contact_offer_id(
            &contact.contact_id,
            "remote_exit",
        ),
        service_uri: "elastos://peer/browser-exit".to_string(),
        service_kind: "remote_exit".to_string(),
        display_name: format!("{}'s Browser Exit", contact.display_name),
        provider_uri: Some("elastos://exit/remote-carrier".to_string()),
        provider_label: say!("server.remote_exit").to_string(),
        policy_summary: say!("server.request_access_from_this_person_a_principal").to_string(),
        status: "requestable".to_string(),
        enabled: false,
        grant_required: true,
        grant_scope: "principal_scoped_remote_exit_grant".to_string(),
        capsule_contract: "browser -> runtime capability -> remote Exit grant -> provider"
            .to_string(),
        source: "people_contact".to_string(),
        share_enabled: None,
        runtime_contract: None,
        contact_id: Some(contact.contact_id.clone()),
        capsule_hint: Some("browser".to_string()),
        route: None,
    });
    offers.push(HomeServiceOfferSummary {
        schema: "elastos.service.offer/v1".to_string(),
        offer_id: super::gateway_home_system::home_services_contact_offer_id(
            &contact.contact_id,
            crate::carrier::ENGINE_SERVICE_KIND,
        ),
        service_uri: crate::carrier::ENGINE_SERVICE_URI.to_string(),
        service_kind: crate::carrier::ENGINE_SERVICE_KIND.to_string(),
        display_name: format!("{}'s Browser Engine", contact.display_name),
        provider_uri: Some("elastos://browser-engine/*".to_string()),
        provider_label: say!("server.remote_engine").to_string(),
        policy_summary: say!("server.ask_this_person_to_run_browser_pages_with_a").to_string(),
        status: "requestable".to_string(),
        enabled: false,
        grant_required: true,
        grant_scope: crate::carrier::browser_engine_binding::EXECUTION_SCOPE.to_string(),
        capsule_contract: "browser -> Runtime service grant -> owner-bound Engine page".to_string(),
        source: "people_contact".to_string(),
        share_enabled: None,
        runtime_contract: None,
        contact_id: Some(contact.contact_id.clone()),
        capsule_hint: Some("browser".to_string()),
        route: None,
    });
    offers.push(HomeServiceOfferSummary {
        schema: "elastos.service.offer/v1".to_string(),
        offer_id: super::gateway_home_system::home_services_contact_offer_id(
            &contact.contact_id,
            super::MODEL_SERVICE_KIND,
        ),
        service_uri: super::MODEL_SERVICE_URI.to_string(),
        service_kind: super::MODEL_SERVICE_KIND.to_string(),
        display_name: format!("{}'s AI model", contact.display_name),
        provider_uri: Some("elastos://model/*".to_string()),
        provider_label: say!("server.remote_model").to_string(),
        policy_summary: say!("server.ask_this_person_to_run_a_shared_ai_model_for").to_string(),
        status: "requestable".to_string(),
        enabled: false,
        grant_required: true,
        grant_scope: super::MODEL_GRANT_SCOPE.to_string(),
        capsule_contract: "assistant -> Runtime service grant -> owner-bound model run".to_string(),
        source: "people_contact".to_string(),
        share_enabled: None,
        runtime_contract: None,
        contact_id: Some(contact.contact_id.clone()),
        capsule_hint: Some("assistant".to_string()),
        route: None,
    });
    offers
}

fn home_services_summary(
    data_dir: &std::path::Path,
    room_summary: &crate::room_service::RoomSummary,
    people: &HomePeopleSummary,
    engine_running: bool,
) -> HomeServicesSummary {
    let mut local_offers = home_local_service_offers(data_dir, room_summary, engine_running);
    local_offers.sort_by(|left, right| {
        left.service_kind
            .cmp(&right.service_kind)
            .then_with(|| left.offer_id.cmp(&right.offer_id))
    });
    let mut remote_offers = people.service_offers.clone();
    remote_offers.extend(home_configured_remote_exit_offers(data_dir));
    remote_offers.sort_by(|left, right| {
        left.service_kind
            .cmp(&right.service_kind)
            .then_with(|| left.display_name.cmp(&right.display_name))
            .then_with(|| left.offer_id.cmp(&right.offer_id))
    });
    HomeServicesSummary {
        local_offer_count: local_offers.len(),
        remote_offer_count: remote_offers.len(),
        local_offers,
        remote_offers,
        ..HomeServicesSummary::default()
    }
}

pub(in crate::api::gateway) fn home_configured_remote_exit_offers(
    data_dir: &std::path::Path,
) -> Vec<HomeServiceOfferSummary> {
    let config_path = data_dir.join("config/exit-provider.json");
    let Some(exits) = std::fs::read_to_string(&config_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|config| {
            config
                .get("remote_carrier_exits")
                .and_then(serde_json::Value::as_array)
                .cloned()
        })
    else {
        return Vec::new();
    };
    exits
        .iter()
        .enumerate()
        .filter_map(home_configured_remote_exit_offer)
        .collect()
}

fn home_configured_remote_exit_offer(
    (index, exit): (usize, &serde_json::Value),
) -> Option<HomeServiceOfferSummary> {
    let id = home_configured_remote_exit_id(exit, index)?;
    let display_name = home_configured_remote_exit_display_name(&id);
    Some(HomeServiceOfferSummary {
        schema: "elastos.service.offer/v1".to_string(),
        offer_id: format!("configured:remote-exit:{id}"),
        service_uri: "elastos://exit/remote-carrier".to_string(),
        service_kind: "remote_exit".to_string(),
        display_name,
        provider_uri: Some("elastos://exit/remote-carrier".to_string()),
        provider_label: say!("server.remote_exit").to_string(),
        policy_summary: say!("server.installed_remote_exit_grant_browser_can_use").to_string(),
        status: "active".to_string(),
        enabled: true,
        grant_required: false,
        grant_scope: "installed_remote_carrier_exit_grant".to_string(),
        capsule_contract:
            "browser -> runtime capability -> installed remote Exit grant -> provider".to_string(),
        source: "configured_remote_exit".to_string(),
        share_enabled: None,
        runtime_contract: None,
        contact_id: None,
        capsule_hint: Some(BROWSER_CAPSULE_ID.to_string()),
        route: None,
    })
}

fn home_configured_remote_exit_id(exit: &serde_json::Value, index: usize) -> Option<String> {
    let raw = exit
        .get("id")
        .and_then(serde_json::Value::as_str)
        .or_else(|| exit.get("grant_id").and_then(serde_json::Value::as_str))
        .unwrap_or("remote-carrier-exit");
    let sanitized = raw
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == ':' {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>();
    let sanitized = sanitized.trim_matches('-').trim();
    if sanitized.is_empty() || sanitized.len() > 128 {
        return Some(format!("remote-carrier-exit-{index}"));
    }
    Some(sanitized.to_string())
}

fn home_configured_remote_exit_display_name(id: &str) -> String {
    let label = id
        .trim()
        .replace(['-', '_', ':'], " ")
        .split_whitespace()
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if label.is_empty() {
        say!("server.remote_browser_exit").to_string()
    } else {
        format!("{label} Browser Exit")
    }
}

fn home_browser_engine_runtime_contract(
    data_dir: &std::path::Path,
) -> HomeServiceRuntimeContractSummary {
    let mut display_modes = std::collections::BTreeSet::new();
    let mut guarantee_levels = std::collections::BTreeSet::new();
    let mut has_microvm = false;
    let mut has_remote_operator_vm = false;
    let mut has_policy_webview = false;
    let mut has_operator_rbi = false;
    let config_path = data_dir.join("config/browser-engine-adapter.json");

    let config = std::fs::read_to_string(&config_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    if let Some(adapters) = config
        .as_ref()
        .and_then(|value| value.get("adapters"))
        .and_then(|value| value.as_array())
    {
        for adapter in adapters {
            if let Some(modes) = adapter
                .get("display_modes")
                .and_then(|value| value.as_array())
            {
                for mode in modes.iter().filter_map(|value| value.as_str()) {
                    if home_browser_engine_supported_display_mode(mode) {
                        display_modes.insert(mode.to_string());
                    }
                }
            }
            let kind = adapter.get("kind").and_then(|value| value.as_str());
            match kind {
                Some("chromium_microvm") => {
                    has_microvm = true;
                    guarantee_levels.insert("mechanism_microvm".to_string());
                    if browser_engine_adapter_uses_remote_vm_launcher(adapter) {
                        has_remote_operator_vm = true;
                    }
                }
                Some("cef") | Some("webview2") | Some("geckoview") | Some("wkwebview") => {
                    has_policy_webview = true;
                    guarantee_levels.insert("policy_webview".to_string());
                }
                Some("selkies_gstreamer")
                | Some("hosted_remote_browser")
                | Some("chromium_headless")
                | Some("contract_proof") => {
                    has_operator_rbi = true;
                    guarantee_levels.insert("operator_rbi".to_string());
                }
                _ => {}
            }
        }
    }

    let backing_substrate = if has_remote_operator_vm {
        "remote_operator_vm"
    } else if has_microvm {
        "local_microvm"
    } else if has_policy_webview {
        "host_policy_webview"
    } else if has_operator_rbi {
        "operator_rbi"
    } else if config_path.is_file() {
        "configured_provider"
    } else {
        "installed_provider"
    };

    HomeServiceRuntimeContractSummary {
        schema: "elastos.service.runtime-contract/v1".to_string(),
        backing_substrate: backing_substrate.to_string(),
        supported_display_modes: display_modes.into_iter().collect(),
        supported_guarantee_levels: guarantee_levels.into_iter().collect(),
        direct_network: false,
        wallet_injection: false,
    }
}

fn home_browser_engine_supported_display_mode(mode: &str) -> bool {
    matches!(mode, "webrtc_remote_display" | "native_surface")
}

fn browser_engine_adapter_uses_remote_vm_launcher(adapter: &serde_json::Value) -> bool {
    let launcher = adapter
        .get("supervisor")
        .and_then(|value| value.get("env"))
        .and_then(|value| value.get("ELASTOS_BROWSER_VM_CONTROL_LAUNCHER"))
        .and_then(|value| value.as_str())
        .or_else(|| {
            adapter
                .get("supervisor")
                .and_then(|value| value.get("program"))
                .and_then(|value| value.as_str())
        })
        .unwrap_or_default();
    std::path::Path::new(launcher)
        .file_name()
        .and_then(|value| value.to_str())
        .map(|name| name.starts_with("browser-vm-remote-vz-launcher"))
        .unwrap_or(false)
}

pub(super) fn home_local_service_offers(
    data_dir: &std::path::Path,
    room_summary: &crate::room_service::RoomSummary,
    engine_running: bool,
) -> Vec<HomeServiceOfferSummary> {
    let mut offers = Vec::new();
    let conversation_status = if room_summary.local_runtime_did.is_none() {
        "identity_required"
    } else if room_summary.browser_access_allowed {
        "available"
    } else {
        "blocked"
    };
    let conversation_policy = room_summary
        .browser_access_block_reason
        .clone()
        .unwrap_or_else(|| say!("server.your_runtime_can_host_trusted_people").to_string());
    offers.push(HomeServiceOfferSummary {
        schema: "elastos.service.offer/v1".to_string(),
        offer_id: "local:carrier:conversation-host".to_string(),
        service_uri: "elastos://carrier/conversation".to_string(),
        service_kind: "conversation_host".to_string(),
        display_name: say!("server.conversation_hosting").to_string(),
        provider_uri: Some("elastos://carrier/room".to_string()),
        provider_label: say!("server.conversation_provider").to_string(),
        policy_summary: conversation_policy,
        status: conversation_status.to_string(),
        enabled: room_summary.local_runtime_did.is_some() && room_summary.browser_access_allowed,
        grant_required: true,
        grant_scope: "room.access".to_string(),
        capsule_contract: "chat-room -> room.access -> conversation provider".to_string(),
        source: "local_runtime".to_string(),
        share_enabled: None,
        runtime_contract: None,
        contact_id: None,
        capsule_hint: Some(CHAT_ROOM_CAPSULE_ID.to_string()),
        route: Some(format!("/apps/{CHAT_ROOM_CAPSULE_ID}/")),
    });
    if data_dir.join("config/exit-provider.json").is_file() {
        offers.push(HomeServiceOfferSummary {
            schema: "elastos.service.offer/v1".to_string(),
            offer_id: "local:provider:browser-exit".to_string(),
            service_uri: "localhost://exit/browser".to_string(),
            service_kind: "remote_exit".to_string(),
            display_name: say!("server.browser_exit").to_string(),
            provider_uri: Some("localhost://exit/*".to_string()),
            provider_label: say!("server.exit_provider").to_string(),
            policy_summary: say!("server.can_be_offered_to_trusted_people_exit").to_string(),
            status: "configured".to_string(),
            enabled: true,
            grant_required: true,
            grant_scope: "principal_scoped_exit_grant".to_string(),
            capsule_contract: "browser -> net capability -> exit grant -> Exit provider"
                .to_string(),
            source: "local_provider".to_string(),
            share_enabled: None,
            runtime_contract: None,
            contact_id: None,
            capsule_hint: Some("browser".to_string()),
            route: None,
        });
    }
    if engine_running
        && (data_dir
            .join("config/browser-engine-adapter.json")
            .is_file()
            || data_dir.join("bin/browser-engine-adapter").is_file())
    {
        let runtime_contract = home_browser_engine_runtime_contract(data_dir);
        let policy_summary = match runtime_contract.backing_substrate.as_str() {
            "remote_operator_vm" => say!("server.delegates_browser_pages_to_an_approved_remote"),
            "local_microvm" => say!("server.runs_isolated_browser_pages_through_a_local"),
            _ => say!("server.runs_browser_pages_only_through_the_browser"),
        };
        offers.push(HomeServiceOfferSummary {
            schema: "elastos.service.offer/v1".to_string(),
            offer_id: "local:provider:browser-engine".to_string(),
            service_uri: "localhost://browser-engine/launch".to_string(),
            service_kind: "browser_engine".to_string(),
            display_name: say!("server.browser_engine").to_string(),
            provider_uri: Some("localhost://browser-engine/*".to_string()),
            provider_label: say!("server.browser_engine_adapter").to_string(),
            policy_summary: policy_summary.to_string(),
            status: "configured".to_string(),
            enabled: true,
            grant_required: true,
            grant_scope: "principal_scoped_browser_engine_grant".to_string(),
            capsule_contract: "browser -> browser-engine capability -> Browser Engine Adapter"
                .to_string(),
            source: "local_provider".to_string(),
            share_enabled: None,
            runtime_contract: Some(runtime_contract),
            contact_id: None,
            capsule_hint: Some(BROWSER_CAPSULE_ID.to_string()),
            route: None,
        });
    }
    if data_dir.join("bin/model-provider").is_file() {
        offers.push(HomeServiceOfferSummary {
            schema: "elastos.service.offer/v1".to_string(),
            offer_id: super::MODEL_LOCAL_OFFER.to_string(),
            service_uri: "localhost://model/offers".to_string(),
            service_kind: super::MODEL_SERVICE_KIND.to_string(),
            display_name: say!("server.ai_model").to_string(),
            provider_uri: Some("localhost://model/*".to_string()),
            provider_label: say!("server.model_provider").to_string(),
            policy_summary: say!("server.share_your_local_ai_model_with_accepted").to_string(),
            status: "configured".to_string(),
            enabled: true,
            grant_required: true,
            grant_scope: super::MODEL_GRANT_SCOPE.to_string(),
            capsule_contract: "assistant -> model capability -> model provider".to_string(),
            source: "local_provider".to_string(),
            share_enabled: None,
            runtime_contract: None,
            contact_id: None,
            capsule_hint: Some("assistant".to_string()),
            route: None,
        });
    }
    if let Ok(cards) = crate::api::hosted_model_share_cards(data_dir) {
        for card in cards {
            let status = if card.share_enabled {
                "configured"
            } else {
                "available"
            };
            offers.push(HomeServiceOfferSummary {
                schema: "elastos.service.offer/v1".to_string(),
                offer_id: card.offer_id,
                service_uri: super::MODEL_SERVICE_URI.to_string(),
                service_kind: super::MODEL_SERVICE_KIND.to_string(),
                display_name: if card.name.is_empty() {
                    format!("{} {}", card.processor, card.model)
                } else {
                    card.name
                },
                provider_uri: Some("localhost://model/*".to_string()),
                provider_label: card.processor,
                policy_summary: card.terms_summary,
                status: status.to_string(),
                enabled: true,
                grant_required: true,
                grant_scope: super::MODEL_GRANT_SCOPE.to_string(),
                capsule_contract: "assistant -> model capability -> model provider".to_string(),
                source: "hosted_connection".to_string(),
                share_enabled: Some(card.share_enabled),
                runtime_contract: None,
                contact_id: None,
                capsule_hint: Some("assistant".to_string()),
                route: None,
            });
        }
    }
    if data_dir.join("bin/ipfs-provider").is_file() {
        offers.push(HomeServiceOfferSummary {
            schema: "elastos.service.offer/v1".to_string(),
            offer_id: "local:provider:content-availability".to_string(),
            service_uri: "elastos://content/availability".to_string(),
            service_kind: "content_availability".to_string(),
            display_name: say!("server.content_availability").to_string(),
            provider_uri: Some("elastos://content/*".to_string()),
            provider_label: say!("server.content_provider_ipfs_backend").to_string(),
            policy_summary: say!("server.pins_and_republishes_selected_content_through")
                .to_string(),
            status: "configured".to_string(),
            enabled: true,
            grant_required: true,
            grant_scope: "principal_scoped_content_grant".to_string(),
            capsule_contract:
                "capsule -> content capability -> availability provider -> ipfs-provider"
                    .to_string(),
            source: "local_provider".to_string(),
            share_enabled: None,
            runtime_contract: None,
            contact_id: None,
            capsule_hint: Some(LIBRARY_CAPSULE_ID.to_string()),
            route: None,
        });
    }
    if data_dir.join("bin/object-provider").is_file() {
        offers.push(HomeServiceOfferSummary {
            schema: "elastos.service.offer/v1".to_string(),
            offer_id: "local:provider:object-storage".to_string(),
            service_uri: "localhost://object/storage".to_string(),
            service_kind: "object_storage".to_string(),
            display_name: say!("server.object_storage").to_string(),
            provider_uri: Some("localhost://object/*".to_string()),
            provider_label: say!("server.object_provider").to_string(),
            policy_summary: say!("server.can_back_spaces_and_shares_object_provider").to_string(),
            status: "configured".to_string(),
            enabled: true,
            grant_required: true,
            grant_scope: "principal_scoped_object_grant".to_string(),
            capsule_contract: "capsule -> object capability -> Object provider".to_string(),
            source: "local_provider".to_string(),
            share_enabled: None,
            runtime_contract: None,
            contact_id: None,
            capsule_hint: Some(LIBRARY_CAPSULE_ID.to_string()),
            route: None,
        });
    }
    if data_dir.join("bin/webspace-provider").is_file() {
        offers.push(HomeServiceOfferSummary {
            schema: "elastos.service.offer/v1".to_string(),
            offer_id: "local:provider:webspace-hosting".to_string(),
            service_uri: "localhost://WebSpaces/hosting".to_string(),
            service_kind: "webspace_hosting".to_string(),
            display_name: say!("server.webspace_hosting").to_string(),
            provider_uri: Some("localhost://WebSpaces/*".to_string()),
            provider_label: say!("server.webspace_provider").to_string(),
            policy_summary: say!("server.can_publish_selected_site_objects_webspace").to_string(),
            status: "configured".to_string(),
            enabled: true,
            grant_required: true,
            grant_scope: "principal_scoped_webspace_grant".to_string(),
            capsule_contract: "capsule -> publish capability -> Webspace provider".to_string(),
            source: "local_provider".to_string(),
            share_enabled: None,
            runtime_contract: None,
            contact_id: None,
            capsule_hint: None,
            route: None,
        });
    }
    offers
}

fn home_profile_card_from_room_profile(
    card: crate::room_service::RoomProfileCardView,
) -> HomeProfileCardSummary {
    HomeProfileCardSummary {
        schema: card.schema,
        profile_id: card.profile_id,
        display_name: card.display_name,
        handle: card.handle,
        updated_at: card.updated_at,
    }
}

/// The one honest name for a member row with no signed profile card. Chat
/// renders the same marker for `profile_verified: false` rows.
pub(super) const HOME_PEOPLE_UNVERIFIED_MEMBER_NAME: &str = say!("server.unverified_device");

pub(in crate::api::gateway) fn home_people_contact_id(member_did: &str) -> String {
    let digest = Sha256::digest(format!("elastos.people.contact.v1:{member_did}").as_bytes());
    format!("contact:{}", hex::encode(&digest[..12]))
}

fn home_room_role_label(role: crate::room_service::RoomRole) -> String {
    match role {
        crate::room_service::RoomRole::Owner => "owner",
        crate::room_service::RoomRole::Admin => "admin",
        crate::room_service::RoomRole::Member => "member",
    }
    .to_string()
}

pub(in crate::api::gateway) fn home_notifications_summary(
    summary: crate::notifications::NotificationSummary,
) -> HomeNotificationsSummary {
    HomeNotificationsSummary {
        unread_count: summary.unread_count,
        attention_count: summary.attention_count,
        quiet_hours: None,
        entries: summary
            .entries
            .into_iter()
            .map(|entry| HomeNotificationEntrySummary {
                requesting_origin: None,
                id: entry.id,
                source_app: entry.source_app,
                kind: entry.kind,
                title: entry.title,
                body: entry.body,
                action_ref: entry
                    .action_ref
                    .map(|action_ref| HomeNotificationActionSummary {
                        app: action_ref.app,
                        action_id: action_ref.action_id,
                    }),
                severity: home_notification_severity(entry.severity).to_string(),
                read: entry.read,
                created_at: entry.created_at,
                passkey_approval: entry.passkey_approval,
                step_up_request: entry.step_up_request,
                ..Default::default()
            })
            .collect(),
    }
}

fn home_notification_severity(
    severity: crate::notifications::NotificationSeverity,
) -> &'static str {
    match severity {
        crate::notifications::NotificationSeverity::Info => "info",
        crate::notifications::NotificationSeverity::Attention => "attention",
        crate::notifications::NotificationSeverity::Critical => "critical",
    }
}
