//! Public ElastOS edge for site roots, publisher objects, and CID content.
//!
//! Owns the browser-facing HTTP application routes and resolves them from
//! runtime-owned state (`MyWebSite`, `ElastOS/SystemServices/Publisher`, and
//! `ElastOS/SystemServices/Edge`) plus read-only CID content.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::ffi::OsStr;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, RawQuery, State};
use axum::http::{
    header::{
        ACCEPT_RANGES, AUTHORIZATION, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH,
        CONTENT_RANGE, CONTENT_TYPE, COOKIE, RANGE, SET_COOKIE,
    },
    HeaderMap, HeaderValue, StatusCode,
};
use axum::response::{
    sse::{Event as SseEvent, KeepAlive, Sse},
    Html, IntoResponse, Redirect, Response,
};
use axum::routing::{delete, get, post, put};
use axum::Extension;
use axum::Json;
use axum::Router;
use elastos_common::localhost::{
    edge_binding_path, edge_site_head_path, my_website_root_path, publisher_site_releases_dir,
    rooted_localhost_fs_path, MY_WEBSITE_URI,
};
use elastos_common::{CapsuleRole, CapsuleType};
use elastos_identity::IdentityManager;
use elastos_runtime::auth::RuntimeAuditEventV1;
use elastos_runtime::provider::ProviderRegistry;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use url::form_urlencoded;

#[path = "gateway_agents.rs"]
mod gateway_agents;
use super::gateway_public_web_viewer;
#[cfg(unix)]
use super::home_lock_gateway as keys;
#[cfg(unix)]
pub(in crate::api) use gateway_agents::finish_task_ended;
pub(in crate::api) use gateway_agents::stop_agents_after_admin_lost;
#[cfg(unix)]
#[path = "gateway_app_services.rs"]
mod gateway_app_services;
#[path = "gateway_assistant.rs"]
mod gateway_assistant;
#[cfg(unix)]
#[path = "gateway_assistant_service.rs"]
mod gateway_assistant_service;
#[path = "gateway_assistant_workspace_v2.rs"]
mod gateway_assistant_workspace_v2;
#[path = "gateway_browser.rs"]
mod gateway_browser;
#[cfg(unix)]
#[path = "gateway_browser_app.rs"]
mod gateway_browser_app;
#[cfg(unix)]
pub(in crate::api) use gateway_browser_app::{
    all_ended as all_browser_apps_ended, ended as browser_app_ended,
};
#[path = "gateway_browser_internet.rs"]
mod gateway_browser_internet;
#[cfg(test)]
#[path = "gateway_r3_stored_root_tests.rs"]
pub(in crate::api) mod r3_stored_root_tests;
#[cfg(unix)]
pub(crate) use gateway_browser::browser_closed_with_home;
pub(crate) use gateway_browser::gateway_browser_operator::{
    register_browser_operator_sessions, BrowserOperatorService,
};
pub(crate) use gateway_browser::gateway_browser_remote::forget_served_pages as forget_served_browser_pages;
pub(crate) use gateway_browser::gateway_browser_remote::invoke as invoke_remote_browser_engine;
pub(crate) use gateway_browser::gateway_browser_remote::provider_transport_ready as browser_remote_provider_transport_ready;
pub(crate) use gateway_browser_internet::{legacy_browser_exit_enabled, BrowserInternetService};
#[cfg(unix)]
#[path = "gateway_app_rights.rs"]
mod gateway_app_rights;
#[path = "gateway_capsule_catalog.rs"]
mod gateway_capsule_catalog;
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "gateway_catalog_service.rs"]
pub(in crate::api) mod gateway_catalog_service;
#[path = "gateway_chat_find.rs"]
mod gateway_chat_find;
#[path = "gateway_collaboration_presence.rs"]
mod gateway_collaboration_presence;
#[path = "gateway_creator_channels.rs"]
mod gateway_creator_channels;
#[path = "gateway_creator_recovery.rs"]
mod gateway_creator_recovery;
#[path = "gateway_custody.rs"]
mod gateway_custody;
#[path = "gateway_esp.rs"]
mod gateway_esp;
#[path = "gateway_frontdoor.rs"]
mod gateway_frontdoor;
#[path = "gateway_guest_saves.rs"]
mod gateway_guest_saves;
#[path = "gateway_home_agent.rs"]
mod gateway_home_agent;
#[path = "gateway_home_cli_mint.rs"]
mod gateway_home_cli_mint;
#[path = "gateway_home_connection.rs"]
mod gateway_home_connection;
#[path = "gateway_home_connections.rs"]
mod gateway_home_connections;
#[path = "gateway_home_desk.rs"]
mod gateway_home_desk;
#[path = "gateway_home_external_link.rs"]
mod gateway_home_external_link;
#[cfg(unix)]
#[path = "gateway_home_key_command.rs"]
mod gateway_home_key_command;
#[path = "gateway_home_number.rs"]
mod gateway_home_number;
#[path = "gateway_home_page.rs"]
pub(in crate::api) mod gateway_home_page;
#[path = "gateway_home_publisher_trust.rs"]
mod gateway_home_publisher_trust;
#[path = "gateway_home_runtime.rs"]
mod gateway_home_runtime;
#[path = "gateway_home_shared_content.rs"]
mod gateway_home_shared_content;
pub(crate) use gateway_home_shared_content::{exact_shared_content_cid, stated_post_size};
#[path = "gateway_home_sleep.rs"]
mod gateway_home_sleep;
#[path = "gateway_home_system.rs"]
mod gateway_home_system;
#[path = "gateway_home_system_ai_provider.rs"]
mod gateway_home_system_ai_provider;
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "gateway_home_system_www.rs"]
mod gateway_home_system_www;
#[path = "gateway_home_tab.rs"]
pub(super) mod gateway_home_tab;
pub(in crate::api) use gateway_home_tab::revision_in_tab;
#[path = "gateway_home_token.rs"]
mod gateway_home_token;
#[path = "gateway_home_update.rs"]
mod gateway_home_update;
#[path = "gateway_home_wallet_connector.rs"]
mod gateway_home_wallet_connector;
#[path = "gateway_identity_key.rs"]
mod gateway_identity_key;
#[path = "gateway_inbox.rs"]
mod gateway_inbox;
#[path = "gateway_inbox_refusals.rs"]
mod gateway_inbox_refusals;
#[path = "gateway_inbox_service.rs"]
mod gateway_inbox_service;
#[path = "gateway_people_contacts.rs"]
mod gateway_people_contacts;
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "gateway_web_access.rs"]
mod gateway_web_access;
pub(in crate::api) use gateway_inbox::grant_answer_gate;
#[cfg(unix)]
#[cfg(test)]
pub(crate) use gateway_inbox::inbox_request_entries_for_test;
pub use gateway_inbox::preview_inbox;
pub(crate) use gateway_inbox_refusals::NO_ANSWER_NOW;
pub use gateway_inbox_refusals::QUESTION_OVER;
use gateway_inbox_refusals::{inbox_audit_refusal, inbox_error, inbox_error_response};

pub(crate) fn forget_plane_shell(api_url: &str) {
    gateway_inbox::forget_shell_url(api_url);
}
#[path = "gateway_inspect_actions.rs"]
mod gateway_inspect_actions;
#[cfg(test)]
pub(crate) use gateway_inspect_actions::agent_plan_approval_block;
pub(crate) use gateway_inspect_actions::agent_plan_result_for_requester;
pub(crate) use gateway_inspect_actions::close_agent_plans;
pub(crate) use gateway_inspect_actions::close_instance_plans;
pub(crate) use gateway_inspect_actions::close_owner_open_plans;
#[cfg(test)]
pub(crate) use gateway_inspect_actions::deny_agent_plan_request;
#[cfg(all(test, unix))]
pub(in crate::api) use gateway_inspect_actions::dispatch_approved_agent_plan;
pub(crate) use gateway_inspect_actions::expire_pending_agent_plans;
#[cfg(unix)]
pub(crate) use gateway_inspect_actions::reconcile_lost_plan_receipts;
#[cfg(test)]
pub(crate) use gateway_inspect_actions::submit_pending_agent_plan;
pub(crate) use gateway_inspect_actions::submit_signed_agent_plan;
#[cfg(all(test, unix))]
pub(in crate::api) use gateway_inspect_actions::{
    clear_plan_dispatch_wait_for_test, set_plan_dispatch_wait_for_test,
};
pub(crate) use gateway_inspect_actions::{close_home_plans, PlanFile};
pub(crate) use gateway_inspect_actions::{
    model_answer, note_refused_plan, open_named_owner_file, plan_asks_model, plan_model, ASK_MODEL,
};
#[cfg(test)]
pub(crate) use gateway_tests::seams;
#[cfg(unix)]
#[path = "gateway_library_service.rs"]
pub(in crate::api) mod gateway_library_service;
#[path = "gateway_marketplace.rs"]
mod gateway_marketplace;
#[path = "gateway_marketplace_buy.rs"]
mod gateway_marketplace_buy;
#[path = "gateway_marketplace_buy_reconcile.rs"]
mod gateway_marketplace_buy_reconcile;
#[path = "gateway_marketplace_capsules.rs"]
mod gateway_marketplace_capsules;
use gateway_marketplace_capsules::{capsules, installing_runtime, refusal, refused};
#[path = "gateway_marketplace_directory.rs"]
mod gateway_marketplace_directory;
#[path = "gateway_marketplace_listing.rs"]
pub(crate) mod gateway_marketplace_listing;
#[path = "gateway_marketplace_pass.rs"]
mod gateway_marketplace_pass;
use gateway_marketplace_pass::{app_pass, paid_apps, pass_channels, passes_on_sale, sell_pass};
#[path = "gateway_model_remote.rs"]
mod gateway_model_remote;
#[path = "gateway_model_service.rs"]
mod gateway_model_service;
#[path = "gateway_owned_copies.rs"]
mod gateway_owned_copies;
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "gateway_paid_witness.rs"]
mod gateway_paid_witness;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use gateway_paid_witness::answer as paid_witness_answer;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) use gateway_paid_witness::ask_for_bundle as ask_wallet_for_bundle;
/// No Home of this system can be a witness yet.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
async fn paid_witness_answer() -> StatusCode {
    StatusCode::NOT_FOUND
}
#[path = "gateway_storage.rs"]
mod gateway_storage;
#[path = "gateway_update_notice.rs"]
mod gateway_update_notice;
pub(in crate::api) use gateway_model_service::deny_grant_and_settle as deny_model_grant_and_settle;
#[cfg(all(test, unix))]
pub(crate) use gateway_model_service::has_run_keeper;
pub(crate) use gateway_model_service::run_result_is_terminal;
pub(crate) use gateway_model_service::{
    invoke as invoke_remote_model, look_after_model_runs, model_grant_id, ModelServiceGrant,
    MODEL_AUTHORITY_TIMEOUT_CODE, MODEL_GRANT_SCHEMA, MODEL_GRANT_SCOPE, MODEL_GRANT_TTL_SECS,
    MODEL_LOCAL_OFFER, MODEL_OPERATIONS, MODEL_SERVICE_KIND, MODEL_SERVICE_URI,
};
#[path = "gateway_onchain_directory.rs"]
mod gateway_onchain_directory;
#[path = "gateway_origin.rs"]
mod gateway_origin;
#[path = "gateway_passkey_step_up.rs"]
mod gateway_passkey_step_up;
#[cfg(unix)]
#[path = "gateway_person_move.rs"]
mod gateway_person_move;
#[cfg(unix)]
#[path = "gateway_photos.rs"]
mod gateway_photos;
#[path = "gateway_provider_proxy.rs"]
mod gateway_provider_proxy;
#[cfg(all(test, unix))]
#[path = "gateway_provider_proxy_tests/hosted_gate.rs"]
mod hosted_gate;
pub(crate) use gateway_provider_proxy::{
    hosted_charge_still_approved, HOSTED_AGENT_RUN_REFUSED, HOSTED_AGENT_RUN_SENTENCE,
};
// Only `home_door` asks it, and that is Unix too.
#[cfg(unix)]
#[path = "gateway_chat_app.rs"]
pub(crate) mod chat_app;
#[path = "gateway_public_ipfs.rs"]
mod gateway_public_ipfs;
#[path = "gateway_public_web_viewer_backend.rs"]
mod gateway_public_web_viewer_backend;
#[cfg(test)]
pub(crate) use gateway_public_web_viewer_backend::wallet_request_for_rights_for_test;
#[path = "gateway_rights.rs"]
mod gateway_rights;
#[path = "gateway_room.rs"]
mod gateway_room;
#[path = "gateway_room_friends.rs"]
mod gateway_room_friends;
#[path = "gateway_screen.rs"]
mod gateway_screen;
#[path = "gateway_search.rs"]
mod gateway_search;
#[path = "gateway_server.rs"]
mod gateway_server;
#[path = "gateway_share_person.rs"]
mod gateway_share_person;
#[path = "gateway_sharing.rs"]
mod gateway_sharing;
#[path = "gateway_site.rs"]
mod gateway_site;
#[path = "gateway_system_app.rs"]
mod gateway_system_app;
#[path = "gateway_transaction_effects.rs"]
mod gateway_transaction_effects;
#[path = "gateway_wallet.rs"]
pub(crate) mod gateway_wallet;
#[path = "gateway_wallet_adapter.rs"]
mod gateway_wallet_adapter;
#[cfg(unix)]
#[path = "gateway_wallet_service.rs"]
pub(in crate::api) mod gateway_wallet_service;
#[path = "gateway_wallet_signin.rs"]
mod gateway_wallet_signin;
#[path = "gateway_walletconnect.rs"]
mod gateway_walletconnect;
#[cfg(test)]
#[path = "gateway_provider_proxy_tests/http_hosted.rs"]
pub(crate) mod http_hosted_agent;
// Only `home_door` asks it, and that is Unix too.
#[cfg(unix)]
#[path = "gateway_people_app.rs"]
pub(crate) mod people_app;
#[cfg(unix)]
#[path = "gateway_people_service.rs"]
pub(crate) mod people_service;
use gateway_agents::*;
#[cfg(unix)]
#[cfg(test)]
use gateway_browser::browser_runtime_stream_socket_path;
use gateway_capsule_catalog::*;
use gateway_collaboration_presence::*;
use gateway_creator_channels::*;
use gateway_creator_recovery::*;
pub(crate) use gateway_creator_recovery::{
    archive_runtime_custody_creator_attempt, runtime_custody_attempt_may_start_over,
    runtime_custody_unfinished_mint_via_gateway, RuntimeCustodyAttemptArchiveOutcome,
    RuntimeCustodyUnfinishedMintOutcome,
};
use gateway_custody::*;
use gateway_esp::*;
use gateway_home_external_link::*;
#[cfg(test)]
pub(crate) use gateway_home_runtime::end_open_removals;
pub use gateway_home_runtime::record_home_revocations;
use gateway_home_runtime::*;
pub(in crate::api) use gateway_home_runtime::{
    finish_home_launch, home_launch_client, launch_unconfirmed, mark_home_launch_dispatched,
};
pub(crate) use gateway_home_runtime::{is_wallet_connector_capsule_id, HOME_LAUNCH_LIMIT};
use gateway_home_shared_content::*;
use gateway_onchain_directory::*;
use gateway_share_person::{
    home_share_file_list, home_share_file_look, home_share_file_send, home_share_file_stop,
};
pub(crate) use gateway_walletconnect::cancel_principal_sockets as cancel_walletconnect_principal_sockets;
pub(crate) use gateway_walletconnect::cancel_session_sockets as cancel_walletconnect_session_sockets;
pub(crate) use gateway_walletconnect::clear_principal_storage as clear_walletconnect_principal_storage;
pub(super) use gateway_walletconnect::page_launch_authority as walletconnect_connector_launch_authority;
pub(crate) use gateway_walletconnect::retire_inactive_attempts as retire_inactive_walletconnect_attempts;

pub(crate) fn principal_root_protected_object_inventory(
    localhost_root: &str,
) -> Vec<crate::auth::PrincipalRootProtectedObjectDeclarationV1> {
    let mut inventory =
        gateway_assistant::principal_root_protected_object_inventory(localhost_root);
    inventory.extend(gateway_home_agent::principal_root_protected_object_inventory(localhost_root));
    inventory
        .extend(gateway_home_system::principal_root_protected_object_inventory(localhost_root));
    inventory.extend(
        gateway_transaction_effects::principal_root_protected_object_inventory(localhost_root),
    );
    inventory.push(gateway_walletconnect::phone::protected_object(
        localhost_root,
    ));
    inventory
}

pub(in crate::api) use gateway_frontdoor::home_resident_owner_context;
pub(in crate::api) use gateway_home_runtime::capsule_icon_variants;
pub(super) use gateway_home_runtime::{gateway_attach_runtime_token, load_live_runtime_coords};
pub(crate) use gateway_home_runtime::{viewer_object_shell_description, viewer_object_shell_title};
pub(in crate::api) use gateway_home_system::drop_frame_shells_for;
pub(crate) use gateway_home_system::drop_frame_shells_served_to;
/// Ends every stream this session opened: Browser page streams and wallet
/// relays. Sign-out and session revoke call this once.
pub(crate) async fn end_holds_of_session(
    state: &GatewayState,
    principal: &str,
    session_id: &str,
) -> anyhow::Result<()> {
    #[cfg(unix)]
    super::home_door::retire_ended(&state.data_dir);
    gateway_browser_internet::cancel_session_instances(state, session_id).await;
    cancel_walletconnect_session_sockets(state, principal, session_id).await
}

/// Ends every stream this person opened. Account removal, passkey revoke,
/// and recovery call this once.
pub(crate) async fn end_holds_of_principal(
    state: &GatewayState,
    principal: &str,
) -> anyhow::Result<()> {
    #[cfg(unix)]
    super::home_door::retire_ended(&state.data_dir);
    gateway_browser_internet::cancel_principal_instances(state, principal).await;
    cancel_walletconnect_principal_sockets(state, principal).await
}

/// Ends Browser streams whose session already ended. Wallet-method removal
/// and a cancelled wallet sign-in call this; another live session of the
/// same person keeps its stream.
pub(crate) async fn end_ended_browser_holds_of_principal(state: &GatewayState, principal: &str) {
    #[cfg(unix)]
    super::home_door::retire_ended(&state.data_dir);
    gateway_browser_internet::cancel_ended_principal_instances(state, principal).await;
}
#[cfg(unix)]
pub(super) use gateway_app_services::release_app_title;
pub(in crate::api) use gateway_home_system::profile_readiness_for_principal;
use gateway_home_system::*;
pub(crate) use gateway_home_system::{
    authorize_home_engine_preparation_cancellation, authorize_home_service_engine,
    authorize_home_service_exit, carrier_contacts, carrier_sender_did_is_contact,
    carrier_sender_may_read, sync_runtime_services_mailboxes,
};
#[cfg(test)]
pub(super) use gateway_home_token::agent_launch_grants_minted_for_test;
#[cfg(test)]
pub(super) use gateway_home_token::bind_device_session_grant;
pub(crate) use gateway_home_token::home_launch_auth_data_dir;
#[cfg(test)]
pub(super) use gateway_home_token::home_session_cookie_name;
#[cfg(unix)]
pub(super) use gateway_home_token::home_session_expiry;
#[cfg(test)]
pub(super) use gateway_home_token::issue_home_agent_launch_token_at_for_test;
pub(super) use gateway_home_token::issue_home_agent_launch_token_with_context;
#[cfg(not(test))]
pub(super) use gateway_home_token::issue_home_launch_token_for_auth_grant;
#[cfg(test)]
pub(crate) use gateway_home_token::issue_home_launch_token_for_auth_grant;
#[cfg(test)]
pub(super) use gateway_home_token::issue_home_launch_token_with_context;
#[cfg(unix)]
#[cfg(test)]
pub(super) use gateway_home_token::launch_principal_root;
pub(super) use gateway_home_token::retire_device_launch_grant;
pub(super) use gateway_home_token::retire_device_launch_grant as remove_device_launch_grant;
#[cfg(test)]
pub(crate) use gateway_home_token::set_test_home_launch_auth_data_dir;
#[cfg(all(test, unix))]
pub(super) use gateway_home_token::sign_direct_launch_for_test;
pub(super) use gateway_home_token::verify_frame_principal;
pub(super) use gateway_home_token::verify_screen_launch;
pub(super) use gateway_home_token::HomeLaunchTokenContext;
pub(super) use gateway_home_token::{
    ensure_live_session_grant, ensure_live_stream_session, give_home_session_cookies,
    home_browser_origin, home_launch_token_header, issue_home_launch_token_for_verified_grant,
    issue_home_projection_launch_token_with_context, issue_home_resident_launch_token,
    issue_launch_page_token, require_app_runtime_wallet_authority,
    require_carried_home_launch_token, require_home_launch_token_binding,
    require_home_launch_token_context, require_home_launch_token_for_any_app_context,
    require_home_launch_token_for_any_context, require_home_page_or_cli_launch_context,
    require_home_projection_launch_token_context, require_home_runtime_wallet_authority,
    require_home_token, require_home_token_context, require_home_viewer_launch_token_context,
    require_internal_shell_agent_launch_grant, require_internal_shell_content_open_context,
    require_internal_shell_launch_grant_principal, require_internal_shell_projection_context,
    require_internal_shell_resident_principal, require_internal_shell_runtime_wallet_authority,
    require_launch_bound_token, require_runtime_wallet_authority, runtime_wallet_authority,
    runtime_wallet_authority_for_system_grant, signed_in_person, take_back_home_session_cookies,
    HomeLaunchContext, RequiredHomeLaunchToken,
};
#[cfg(unix)]
pub(super) use gateway_home_token::{from_terminal, passkey_since_closed};
pub(crate) use gateway_home_token::{RuntimeWalletAuthority, VerifiedLaunchGrant};
pub(super) use gateway_home_update::home_unlocked;
use gateway_home_update::*;
use gateway_people_contacts::*;
pub(super) use gateway_wallet::provision_default_evm_wallet_on_enrollment;
#[cfg(unix)]
pub(super) use gateway_wallet::provision_deferred_default_evm_wallet;

#[cfg(test)]
pub(super) use gateway_home_system_ai_provider::{
    clear_hosted_ai_validate_doubles, install_openrouter_models_double,
    install_venice_validate_double, OpenRouterModelsDouble, VeniceAuthDouble,
};

pub use gateway_home_cli_mint::{run_exported_home_cli_launch_grant, AppChange};

/// Ask the running Home for a grant that covers this one change.
#[cfg(unix)]
pub async fn request_app_change_grant(url: &str, change: &AppChange) -> anyhow::Result<String> {
    gateway_home_cli_mint::request_app_change_grant(url, change).await
}

/// The same for one command about Home's keys.
#[cfg(unix)]
pub async fn request_security_grant(url: &str, command: KeyCommand) -> anyhow::Result<String> {
    request_app_change_grant(url, &AppChange::Keys(command)).await
}
use gateway_home_cli_mint::{
    home_cli_mint_approve, home_cli_mint_begin, home_cli_mint_cancel, home_cli_mint_claim,
    home_cli_mint_request, home_cli_mint_waiting,
};
#[cfg(unix)]
pub use gateway_home_key_command::KeyCommand;
#[cfg(unix)]
pub(super) use gateway_home_key_command::{covers_key_command, owner_of_key_command};
#[cfg(test)]
pub(crate) use gateway_home_token::issue_home_launch_token;
#[cfg(test)]
pub(in crate::api) use gateway_home_token::{
    decode_home_launch_token_payload_for_test, local_home_launch_token_context, uuid_like_token,
};
#[cfg(unix)]
#[cfg(test)]
pub(in crate::api) use gateway_home_token::{
    issue_expired_home_launch_token_with_context, issue_expired_home_projection_token_with_context,
};
use gateway_home_wallet_connector::*;
use gateway_inbox::*;
use gateway_inspect_actions::*;
use gateway_marketplace::protected_content_default_pool_connect;
use gateway_marketplace_buy::*;
pub(crate) use gateway_marketplace_buy::{
    runtime_custody_buy_offer_via_gateway, RuntimeMarketBuyRefusal,
};
use gateway_marketplace_buy_reconcile::*;
use gateway_marketplace_directory::*;
use gateway_marketplace_listing::*;
use gateway_origin::*;
use gateway_passkey_step_up::*;
#[cfg(test)]
pub(crate) use gateway_passkey_step_up::{
    advance_passkey_step_up_clock_for_test, consumed_passkey_step_up_count_for_test,
    issue_passkey_step_up_token_at_for_test, issue_passkey_step_up_token_for_test,
};
pub(super) use gateway_passkey_step_up::{
    consume_or_recover_passkey_step_up_effect, consume_passkey_step_up_for_effect,
    consume_passkey_step_up_token, consume_passkey_step_up_token_after,
    consume_passkey_step_up_token_with_approver, passkey_step_up_token_approver_unchecked,
    require_hosted_step_up_launch,
};
use gateway_provider_proxy::*;
pub(crate) use gateway_provider_proxy::{
    advance_aborted_escrow_for_resume, bus_model_provider_request,
    complete_runtime_custody_quorum_listing, creator_publish_continuation_completed,
    end_library_uploads, place_runtime_custody_listing_copies,
    resolve_runtime_custody_creator_publish_binding, runtime_custody_buy_via_gateway,
    runtime_custody_download_owned_copy_via_gateway, runtime_custody_publish_object_via_gateway,
    runtime_custody_publish_via_gateway, ResolvedProtectedContentMintReceipt,
    ResolvedProtectedContentVerifiedListing,
};
#[cfg(test)]
pub(crate) use gateway_provider_proxy::{
    runtime_custody_publish_creator_tail_for_test, runtime_custody_resume_creator_tail_for_test,
};
use gateway_public_ipfs::*;
use gateway_room::*;
pub(crate) use gateway_room::{
    cookie_value_from_headers, guest_cookie_header, request_uses_tls,
    set_browser_session_cookie_header,
};
pub use gateway_server::start_gateway_server;
pub(crate) use gateway_server::start_gateway_server_with_ready;
pub use gateway_server::GatewayCollaborationContext;
pub(crate) use gateway_server::{advertised_gateway_urls, shutdown_signal};
pub(crate) use gateway_server::{asking_again, port_retry_wait, PORT_TRIES};
#[cfg(unix)]
pub(crate) use gateway_server::{bind_gateway, serve_gateway};
pub(in crate::api) use gateway_sharing::answer as answer_sharing;
pub(crate) use gateway_sharing::SharingCall;
use gateway_site::*;
pub(super) use gateway_site::{content_type, validate_file_path};
pub(in crate::api) use gateway_system_app::answer_run as answer_system;
pub(in crate::api) use gateway_system_app::PictureParts;
pub(crate) use gateway_system_app::SystemCall;
use gateway_transaction_effects::*;
use gateway_wallet::*;
pub(crate) use gateway_wallet::{
    ensure_wallet_connector_configured, ensure_wallet_connector_configured_async,
};

/// A capsule this Home does not offer is absent everywhere: not served, not
/// launchable and not in the catalog. WalletConnect waits for an operator-pinned
/// config, and a release can leave an app out itself.
// Async callers yield while synchronous inventory reads verify pinned assets.
pub(crate) async fn blocking_capsule_inventory<T: Send + 'static>(
    read: impl FnOnce() -> T + Send + 'static,
) -> T {
    tokio::task::spawn_blocking(read)
        .await
        .expect("capsule inventory worker failed")
}

pub(crate) async fn capsule_is_offered_async(data_dir: &std::path::Path, name: &str) -> bool {
    capsule_visibility_policy(data_dir, name)
        && ensure_wallet_connector_configured_async(data_dir, name)
            .await
            .is_ok()
}

pub(crate) fn capsule_is_offered(data_dir: &std::path::Path, name: &str) -> bool {
    capsule_visibility_policy(data_dir, name)
        && ensure_wallet_connector_configured(data_dir, name).is_ok()
}

fn capsule_visibility_policy(data_dir: &std::path::Path, name: &str) -> bool {
    if name != CUSTODY_CAPSULE_ID {
        return !crate::release_left_out::leaves_out_app(data_dir, name);
    }
    let wci_operated = crate::host_trust::host_trusted(data_dir);
    let pool_installed = match crate::custody_pool_setup::pool_installed(data_dir) {
        Ok(installed) => installed,
        Err(error) => {
            tracing::warn!(
                error = %format!("{error:#}"),
                "Custody installation state is unreadable; keeping Custody visible"
            );
            return true;
        }
    };
    let pool_served =
        match crate::protected_content_config::served_custody_pool_configured_read_only(data_dir) {
            Ok(served) => served,
            Err(error) => {
                tracing::warn!(
                    error = %format!("{error:#}"),
                    "Custody served-pool state is unreadable; keeping Custody visible"
                );
                return true;
            }
        };
    let operator_enabled = std::env::var("ELASTOS_CUSTODY_UI")
        .ok()
        .is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "enabled"
            )
        });
    custody_capsule_visible(wci_operated, pool_installed, pool_served, operator_enabled)
}

fn custody_capsule_visible(
    wci_operated: bool,
    pool_installed: bool,
    pool_served: bool,
    operator_enabled: bool,
) -> bool {
    wci_operated || pool_installed || pool_served || operator_enabled
}
pub(super) use gateway_wallet_adapter::{RuntimeWalletAdapter, WalletLockedError};

/// Largest single file the gateway serves or Library accepts (100 MiB). Gateway
/// reads ask the local store for at most this, below the transfer ceiling.
const MAX_GATEWAY_FILE_SIZE: usize = 100 * 1024 * 1024;
const _: () = assert!(MAX_GATEWAY_FILE_SIZE <= elastos_common::MAX_WHOLE_CONTENT_BYTES);
const LIBRARY_UPLOAD_CHUNK_MAX_BYTES: usize = 768 * 1024;
const BROWSER_FILE_UPLOAD_BYTES: usize = 16 * 1024 * 1024;
const BROWSER_INPUT_BODY_MAX_BYTES: usize = (BROWSER_FILE_UPLOAD_BYTES.div_ceil(3) * 4) + 64 * 1024;
const GATEWAY_VERSION: &str = env!("ELASTOS_VERSION");
const MANAGED_WALLET_CHAIN_NAMESPACES: &[&str] = &[
    "eip155:20",
    "eip155:8453",
    "bip122:000000000019d6689c085ae165831e93",
];
const WALLET_APPROVAL_REQUEST_TTL_SECS: u64 = 10 * 60;
const WALLET_PRICE_CACHE_TTL_SECS: u64 = 90;
const WALLET_PRICE_API_URL: &str = "https://api.coingecko.com/api/v3/simple/price";
const WALLET_PRICE_SOURCE_ENV: &str = "ELASTOS_WALLET_PRICE_SOURCE";
const WALLET_PRICE_HTTP_REQUEST_ID: &str = "wallet-prices";
const WALLET_PRICE_HTTP_APPROVE_ACTION_ID: &str = "wallet-price-http-approve:coingecko";
const WALLET_PRICE_HTTP_DENY_ACTION_PREFIX: &str = "wallet-price-http-deny:";

// Channel discovery for the creator page. The directory is an INDEX, never an
// authority: it says which channels a creator is likely to want offered, and
// the chain decides whether a mint on the chosen one is permitted. It is
// therefore allowed to be absent, stale or wrong without blocking a mint --
// the picker keeps the configured channel and a typed address either way.
//
// Deliberately its own policy, request and actions rather than the wallet's:
// approving market prices must not silently approve a second external service.
const CREATOR_CHANNELS_CACHE_TTL_SECS: u64 = 5 * 60;
const CREATOR_CHANNELS_SOURCE_ENV: &str = "ELASTOS_CREATOR_CHANNELS_SOURCE";
/// The GraphQL index of on-chain state this Home reads.
///
/// Named for what it is rather than for the first question asked of it or for
/// whoever runs it today: the channel list is one query at this endpoint, and
/// anything else this Runtime later reads about chain state is the same
/// address. Creator and Marketplace share its read-only public-directory
/// grant; wallet, signing and write authority stay separate.
///
/// It indexes ONE chain, so a Home minting somewhere else must point this at
/// that chain's index; the default is the one this deployment settles on.
const ONCHAIN_GRAPHQL_URL_ENV: &str = "ELASTOS_ONCHAIN_GRAPHQL_URL";
const ONCHAIN_GRAPHQL_DEFAULT_URL: &str = "https://base.ela.city/api/2.0/graphql";
const CREATOR_CHANNELS_HTTP_APPROVED_ENV: &str = "ELASTOS_CREATOR_CHANNELS_HTTP_APPROVED";
const PUBLIC_DIRECTORY_POLICY_SCHEMA: &str = "elastos.public-directory-policy/v1";
const PUBLIC_DIRECTORY_POLICY_ROOT: &str = "localhost://Local/Shared/System/Catalog";
const PUBLIC_DIRECTORY_POLICY_FILE: &str = "public-directory-policy.json";
const CREATOR_CHANNELS_LEGACY_POLICY_SCHEMA: &str = "elastos.creator.channel-directory-policy/v1";
const CREATOR_CHANNELS_LEGACY_POLICY_ROOT: &str = "localhost://Local/Shared/System/Creator";
const CREATOR_CHANNELS_LEGACY_POLICY_FILE: &str = "channel-directory-policy.json";
const CREATOR_CHANNELS_HTTP_REQUEST_ID: &str = "creator-channels";
const CREATOR_CHANNELS_HTTP_APPROVE_ACTION_ID: &str =
    "creator-channels-http-approve:onchain-graphql";
const CREATOR_CHANNELS_HTTP_DENY_ACTION_PREFIX: &str = "creator-channels-http-deny:";

// The Marketplace reads the same index the Creator's picker reads, to list
// the channels that publish protected items. Either surface may request the
// shared read-only directory grant; their requests and audit streams remain
// distinct.
const MARKETPLACE_DIRECTORY_CACHE_TTL_SECS: u64 = 5 * 60;
const MARKETPLACE_DIRECTORY_SOURCE_ENV: &str = "ELASTOS_MARKETPLACE_DIRECTORY_SOURCE";
const MARKETPLACE_DIRECTORY_HTTP_APPROVED_ENV: &str = "ELASTOS_MARKETPLACE_DIRECTORY_HTTP_APPROVED";
const MARKETPLACE_DIRECTORY_LEGACY_POLICY_SCHEMA: &str = "elastos.marketplace.directory-policy/v1";
const MARKETPLACE_DIRECTORY_LEGACY_POLICY_ROOT: &str =
    "localhost://Local/Shared/System/Marketplace";
const MARKETPLACE_DIRECTORY_LEGACY_POLICY_FILE: &str = "market-directory-policy.json";
const MARKETPLACE_DIRECTORY_HTTP_REQUEST_ID: &str = "marketplace-directory";
const MARKETPLACE_DIRECTORY_HTTP_APPROVE_ACTION_ID: &str =
    "marketplace-directory-http-approve:onchain-graphql";
const MARKETPLACE_DIRECTORY_HTTP_DENY_ACTION_PREFIX: &str = "marketplace-directory-http-deny:";
pub(crate) const HOME_LAUNCH_TRUSTED_SIGNER_DID_ENV: &str =
    "ELASTOS_HOME_LAUNCH_TRUSTED_SIGNER_DID";
pub(crate) const HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR_ENV: &str =
    "ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR";
pub const HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV: &str =
    "ELASTOS_HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID";
pub const HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV: &str = "ELASTOS_HOME_CLI_AUTH_CONTEXT_SESSION_ID";
pub const HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV: &str =
    "ELASTOS_HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID";
pub const HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV: &str = "ELASTOS_HOME_CLI_AUTH_CONTEXT_GRANT_ID";
pub const HOME_CLI_GATEWAY_API_URL_ENV: &str = "ELASTOS_HOME_CLI_GATEWAY_API_URL";
const WALLET_PRICE_IDS: &[(&str, &str)] = &[
    ("BTC", "bitcoin"),
    ("ETH", "ethereum"),
    ("ELA", "elastos"),
    ("USDC", "usd-coin"),
    ("USDT", "tether"),
];
pub(crate) const ROOM_SESSION_COOKIE: &str = "room-session";
pub(crate) const BROWSER_SESSION_COOKIE: &str = "browser-session";
pub(crate) const HOME_SESSION_COOKIE: &str = "home-session";
use crate::auth::HOME_LAUNCH_TOKEN_DOMAIN;
const HOME_LAUNCH_TOKEN_TTL_SECS: u64 = 12 * 60 * 60;
const HOME_BROWSER_STATE_SCHEMA: &str = "elastos.home.browser-state/v1";
const HOME_BROWSER_STATE_MAX_BYTES: usize = 64 * 1024;
const HOME_BROWSER_OTHER_SESSIONS_MAX: usize = 8;
const DOCUMENTS_CAPSULE_ID: &str = "documents";
const LIBRARY_CAPSULE_ID: &str = "library";
const CREATOR_CAPSULE_ID: &str = "creator";
const MARKETPLACE_CAPSULE_ID: &str = "marketplace";
const INBOX_CAPSULE_ID: &str = "inbox";
const PEOPLE_CAPSULE_ID: &str = "people";
const CUSTODY_CAPSULE_ID: &str = "custody";

/// Announce this Home's people from the Runtime.
pub async fn publish_runtime_owned_presence(
    data_dir: &std::path::Path,
    port: &crate::collaboration_presence::CollaborationPresenceProductPort,
    now: u64,
) -> anyhow::Result<usize> {
    gateway_collaboration_presence::publish_runtime_owned_presence(data_dir, port, now).await
}

pub fn capsule_catalog_snapshot(data_dir: &std::path::Path) -> serde_json::Value {
    serde_json::to_value(gateway_capsule_catalog::capsule_catalog_summary(data_dir)).unwrap_or_else(
        |_| serde_json::json!({ "schema": "elastos.capsules.catalog/v1", "capsules": [] }),
    )
}

pub fn capsule_interface_registry_snapshot(data_dir: &std::path::Path) -> serde_json::Value {
    serde_json::to_value(gateway_capsule_catalog::capsule_interface_registry_summary(
        data_dir,
    ))
    .unwrap_or_else(
        |_| serde_json::json!({ "schema": "elastos.capsules.interfaces/v1", "interfaces": [] }),
    )
}

pub fn capsule_affordance_static_executable(
    method: &elastos_common::CapsuleAffordanceDescriptor,
) -> bool {
    gateway_capsule_catalog::capsule_affordance_static_executable(method)
}

pub fn home_services_snapshot(data_dir: &std::path::Path) -> serde_json::Value {
    serde_json::to_value(gateway_home_runtime::home_state(data_dir).services)
        .unwrap_or_else(|_| serde_json::json!({ "schema": "elastos.runtime.services/v1" }))
}

pub fn home_targets_snapshot(data_dir: &std::path::Path) -> serde_json::Value {
    serde_json::to_value(gateway_home_runtime::home_targets(data_dir))
        .unwrap_or_else(|_| serde_json::json!([]))
}

pub fn home_active_shell_snapshot(data_dir: &std::path::Path) -> anyhow::Result<serde_json::Value> {
    gateway_home_system::home_active_shell_snapshot_value(data_dir, None)
}

pub fn issue_local_runtime_home_launch_token(
    data_dir: &std::path::Path,
    app: &str,
) -> anyhow::Result<String> {
    gateway_home_token::issue_local_runtime_home_launch_token(data_dir, app)
}

fn gateway_owned_home_cli_launch_context_from_env(
    data_dir: &std::path::Path,
) -> anyhow::Result<Option<HomeLaunchTokenContext>> {
    if std::env::var_os(crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV).as_deref()
        != Some(OsStr::new("1"))
    {
        return Ok(None);
    }
    let required_env = |key: &str| -> anyhow::Result<String> {
        std::env::var(key)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow::anyhow!("{key} is missing"))
    };
    // No proof binding is not a checked grant. Return nothing so the caller
    // uses the device mint, which accepts only home and home-cli.
    let Some(proof_binding_id) = std::env::var(HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    Ok(Some(home_launch_token_context_from_parts(
        data_dir,
        &required_env(HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV)?,
        &required_env(HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV)?,
        Some(proof_binding_id.as_str()),
        &required_env(HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV)?,
    )?))
}

pub fn gateway_owned_home_cli_authority_available(data_dir: &std::path::Path) -> bool {
    gateway_owned_home_cli_launch_context_from_env(data_dir)
        .ok()
        .flatten()
        .is_some()
}

pub fn issue_gateway_owned_home_cli_launch_token(
    data_dir: &std::path::Path,
    app: &str,
) -> anyhow::Result<Option<String>> {
    let Some(context) = gateway_owned_home_cli_launch_context_from_env(data_dir)? else {
        return Ok(None);
    };
    let app = app.trim();
    if app.is_empty() {
        anyhow::bail!("home launch token context is incomplete");
    }
    // The projection's authority is home. The verifier checks the live grant
    // against that authority, so the mint does the same check before it signs.
    let Some(proof_binding_id) = context.proof_binding_id().filter(|value| !value.is_empty())
    else {
        anyhow::bail!("home launch token is missing authority context");
    };
    let grant = crate::auth::load_active_session_grant(
        &gateway_home_token::home_launch_auth_data_dir(data_dir),
        context.session_id(),
        now_ts(),
    )?;
    if grant.principal_id != context.principal_id()
        || grant.proof_binding_id != proof_binding_id
        || grant.grant_id != context.grant_id()
    {
        anyhow::bail!("home launch token authority context mismatch");
    }
    if !grant.apps.iter().any(|allowed| allowed == HOME_CAPSULE_ID) {
        anyhow::bail!("auth session grant is not authorized for app");
    }
    Ok(Some(
        gateway_home_token::issue_home_projection_launch_token_with_context(
            data_dir, app, app, &context,
        )?,
    ))
}

/// Refuse an exported Home CLI grant. This function does not read the process
/// environment and does not sign a launch grant.
pub fn issue_gateway_owned_home_cli_launch_grant(
    _data_dir: &std::path::Path,
) -> anyhow::Result<String> {
    anyhow::bail!("exported home cli grant requires a fresh passkey approval");
}

#[cfg(test)]
fn issue_home_cli_launch_grant_for_context(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<String> {
    if context.root().kind() != Some(crate::auth::PrincipalKind::Human) {
        anyhow::bail!("a human Home owner is required");
    }
    gateway_home_system::require_admin_principal(
        &gateway_home_token::home_launch_auth_data_dir(data_dir),
        context,
    )?;
    gateway_home_token::issue_home_projection_launch_token_with_context(
        data_dir,
        "home-launch",
        HOME_CLI_SHELL_ID,
        context,
    )
}

pub fn gateway_owned_home_cli_active_shell_snapshot(
    data_dir: &std::path::Path,
) -> anyhow::Result<Option<serde_json::Value>> {
    let Some(context) = gateway_owned_home_cli_launch_context_from_env(data_dir)? else {
        return Ok(None);
    };
    Ok(Some(gateway_home_system::home_active_shell_snapshot_value(
        data_dir,
        Some(&context),
    )?))
}

fn home_launch_token_context_from_parts(
    data_dir: &std::path::Path,
    principal_id: &str,
    session_id: &str,
    proof_binding_id: Option<&str>,
    grant_id: &str,
) -> anyhow::Result<HomeLaunchTokenContext> {
    let principal_id = principal_id.trim();
    let session_id = session_id.trim();
    let grant_id = grant_id.trim();
    if principal_id.is_empty() || session_id.is_empty() || grant_id.is_empty() {
        anyhow::bail!("home launch token context is incomplete");
    }
    let proof_binding_id = proof_binding_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned);
    let auth_data_dir = gateway_home_token::home_launch_auth_data_dir(data_dir);
    if let Some(proof_binding_id) = proof_binding_id.as_deref() {
        let grant = crate::auth::load_active_session_grant(&auth_data_dir, session_id, now_ts())?;
        if grant.principal_id != principal_id
            || grant.proof_binding_id != proof_binding_id
            || grant.grant_id != grant_id
        {
            anyhow::bail!("home launch token authority context mismatch");
        }
    }
    let root = crate::auth::ResolvedPrincipalRoot::resolve(data_dir, &auth_data_dir, principal_id)?;
    Ok(HomeLaunchTokenContext::resolved(
        root,
        session_id.to_string(),
        proof_binding_id,
        grant_id.to_string(),
    ))
}
const BROWSER_CAPSULE_ID: &str = "browser";
const SERVICES_CAPSULE_ID: &str = "services";
/// The app a person opens from System to see and change what they share.
pub(crate) const SHARING_APP: &str = SERVICES_CAPSULE_ID;
pub(crate) const SYSTEM_CAPSULE_ID: &str = "system";
const SYSTEM_ROUTE: &str = "/apps/system/";
const CHAT_ROOM_CAPSULE_ID: &str = "chat-room";
pub(crate) const WALLET_METAMASK_CAPSULE_ID: &str = "wallet-metamask";
pub(crate) const WALLET_ESC_RPC: &str = "https://api.elastos.io/esc";
pub(crate) const WALLET_BASE_RPC: &str = "https://mainnet.base.org";
pub(crate) const WALLET_CAPSULE_ID: &str = "wallet";
pub(crate) const WALLET_UNISAT_CAPSULE_ID: &str = "wallet-unisat";
pub(crate) const WALLET_WALLETCONNECT_CAPSULE_ID: &str = "wallet-walletconnect";
const WALLET_CONNECTOR_CAPSULE_IDS: &[&str] = &[
    WALLET_METAMASK_CAPSULE_ID,
    WALLET_UNISAT_CAPSULE_ID,
    WALLET_WALLETCONNECT_CAPSULE_ID,
];
pub(crate) const HOME_CAPSULE_ID: &str = "home";
pub(crate) const HOME_GUI_SHELL_ID: &str = "home-gui";
pub(crate) const HOME_CLI_SHELL_ID: &str = "home-cli";
/// The desktop as a sealed view, beside the page of the same desktop.
pub(crate) const HOME_DESK_SHELL_ID: &str = "home-desk";
pub(super) const HOME_ROUTE: &str = "/home/";
pub(crate) const WALLETCONNECT_CONFIG_SCHEMA: &str = "elastos.walletconnect.connector/v1";
pub(crate) const WALLETCONNECT_CONFIG_PATH: &str =
    "ElastOS/SystemServices/WalletConnect/config.json";
pub(crate) const WALLETCONNECT_SDK_PATH: &str =
    "capsules/wallet-walletconnect/vendor/reown-appkit.js";
pub(crate) const WALLETCONNECT_SDK_PACKAGE: &str = "@walletconnect/ethereum-provider";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WalletConnectConnectorConfig {
    schema: String,
    project_id: String,
    sdk_package: String,
    sdk_version: String,
    sdk_sha256: String,
}

#[derive(Debug, Clone, Serialize)]
struct WalletPriceQuote {
    usd: f64,
    #[serde(rename = "change24h")]
    change_24h: f64,
}

#[derive(Debug, Serialize)]
struct WalletPricesResponse {
    #[serde(rename = "asOf")]
    as_of: u64,
    stale: bool,
    unavailable: bool,
    prices: BTreeMap<String, WalletPriceQuote>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

#[path = "gateway_creator_channel_models.rs"]
mod creator_channel_models;
use creator_channel_models::{CreatorChannelEntry, CreatorChannelsResponse};

#[derive(Clone)]
pub struct GatewayState {
    pub(crate) browser_internet: Arc<BrowserInternetService>,
    pub(crate) walletconnect: Arc<gateway_walletconnect::WalletConnectService>,
    pub(crate) carrier_endpoint: Option<iroh::Endpoint>,
    pub provider_registry: Option<Arc<ProviderRegistry>>,
    pub(crate) collaboration_chat_product_port:
        Option<crate::collaboration_product::CollaborationChatProductPort>,
    pub(crate) collaboration_presence_product_port:
        Option<crate::collaboration_presence::CollaborationPresenceProductPort>,
    pub(crate) collaboration_discovery_service:
        Option<crate::collaboration_discovery_runtime::CollaborationDiscoveryService>,
    pub identity_manager: Arc<OnceLock<Arc<tokio::sync::Mutex<IdentityManager>>>>,
    pub cache_dir: PathBuf,
    /// Runtime data directory backing rooted Publisher/Edge/MyWebSite state.
    pub data_dir: PathBuf,
}

pub(crate) fn is_trusted_home_shell_id(name: &str) -> bool {
    matches!(
        name,
        HOME_GUI_SHELL_ID | HOME_CLI_SHELL_ID | HOME_DESK_SHELL_ID
    )
}

impl GatewayState {
    pub(crate) fn identity_manager(
        &self,
    ) -> anyhow::Result<Arc<tokio::sync::Mutex<IdentityManager>>> {
        if let Some(manager) = self.identity_manager.get() {
            return Ok(manager.clone());
        }

        let manager = Arc::new(tokio::sync::Mutex::new(IdentityManager::new(
            self.data_dir.clone(),
        )?));
        if self.identity_manager.set(manager.clone()).is_ok() {
            return Ok(manager);
        }
        self.identity_manager
            .get()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("passkey identity manager unavailable"))
    }
}

#[path = "gateway_home_apps.rs"]
mod home_apps;
pub(crate) use home_apps::app_admission_runtime;
use home_apps::{
    app_checker, install_home_app, remove_home_app, remove_home_service, removed_app_answer,
    serve_app_catalog,
};
pub(super) use home_apps::{refresh_catalog, CatalogRefreshRequest};

/// Home knows who asks for this install, so it can check their pass for a paid app.
async fn installs_for(
    runtime: &crate::runtime::Runtime,
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) {
    if let Some(registry) = &state.provider_registry {
        let home = home_launch_auth_data_dir(&state.data_dir);
        let gate = crate::provider_access_gate(registry.clone(), home).await;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let gate = gateway_paid_witness::asking(gate, state, context);
        runtime.installs_for(context.principal_id(), gate).await;
    }
}

async fn refresh_home_catalog(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(request): Json<CatalogRefreshRequest>,
) -> Response {
    use crate::app_catalog_sync::RefreshError;
    if gateway_home_cli_mint::home_admin_context(&state.data_dir, &headers).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let carrier = state.carrier_endpoint.as_ref();
    // Looked at by itself: inside the types of its route the compiler counts the network's
    // types too deep on Linux, in a build folder that had another version before.
    type Refresh<'a> = dyn std::future::Future<Output = anyhow::Result<u64>> + Send + 'a;
    let refresh = refresh_catalog(&state.data_dir, carrier, &request);
    let refresh: std::pin::Pin<Box<Refresh<'_>>> = Box::pin(refresh);
    match refresh.await {
        Ok(sequence) => Json(serde_json::json!({"sequence": sequence})).into_response(),
        Err(error) => {
            let (status, reason) = match error.downcast_ref::<RefreshError>() {
                Some(RefreshError::Download | RefreshError::Stage) => {
                    (StatusCode::BAD_GATEWAY, error.to_string())
                }
                Some(RefreshError::Unavailable) => {
                    tracing::warn!("catalog refresh unavailable: {error:#}");
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        RefreshError::Unavailable.to_string(),
                    )
                }
                None if [
                    crate::app_install::NEEDS_HELPER,
                    crate::app_install::PAID_UPDATE,
                ]
                .contains(&error.to_string().as_str()) =>
                {
                    (StatusCode::CONFLICT, error.to_string())
                }
                None => {
                    tracing::warn!("catalog refresh refused: {error:#}");
                    (StatusCode::FORBIDDEN, "catalog_refresh_refused".into())
                }
            };
            (status, Json(serde_json::json!({"error":reason}))).into_response()
        }
    }
}

async fn list_home_apps(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    if gateway_home_cli_mint::home_admin_context(&state.data_dir, &headers).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    match crate::app_install::list_installed_apps(&state.data_dir) {
        Ok(apps) => Json(serde_json::json!({"apps":apps})).into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            say!("server.cannot_read_installed_apps"),
        )
            .into_response(),
    }
}

pub fn gateway_router(state: GatewayState) -> Router {
    gateway_router_with_api_url(state, "http://localhost".to_string())
}

fn apply_capsule_cors_headers(headers: &mut HeaderMap, origin: &HeaderValue) {
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN,
        origin.clone(),
    );
    headers.append(
        axum::http::header::VARY,
        HeaderValue::from_static(
            "Origin, Access-Control-Request-Method, Access-Control-Request-Headers",
        ),
    );
}

/// Somebody who finished a move to another Home saves nothing here any more.
async fn refuse_saves_after_a_move(
    State(data_dir): State<PathBuf>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    #[cfg(unix)]
    if let Some(refused) = gateway_person_move::refusal(&data_dir, &request) {
        return refused;
    }
    let _ = data_dir;
    next.run(request).await
}

pub(crate) fn gateway_router_with_api_url(state: GatewayState, gateway_api_url: String) -> Router {
    let (app, services) = gateway_routes(
        state,
        gateway_api_url,
        #[cfg(unix)]
        Default::default(),
    );
    #[cfg(unix)]
    services.serve();
    #[cfg(not(unix))]
    let () = services;
    app
}

/// What Home's page asks for the picture in the sealed Browser. The app itself
/// asks through its door, which only Unix has.
fn browser_app_routes() -> Router<GatewayState> {
    let routes = Router::new();
    #[cfg(unix)]
    let routes = routes.route(
        "/api/apps/browser/picture",
        post(gateway_browser_app::picture_route),
    );
    routes
}

/// Who answers for Home's own services, for the door between Home's processes.
#[cfg(unix)]
type HomeServices = gateway_app_services::GatewayServices;
#[cfg(not(unix))]
type HomeServices = ();

fn gateway_routes(
    mut state: GatewayState,
    gateway_api_url: String,
    #[cfg(unix)] key_tasks: super::home_lock_gateway::KeyTasks,
) -> (Router, HomeServices) {
    // Identity opens the Home root without following links. Resolve a linked
    // root once for admission and all handlers, leaving Auth checks in place.
    if state.data_dir.is_symlink() {
        state.data_dir = crate::auth_state_files::home_key(&state.data_dir);
    }
    #[cfg(unix)]
    gateway_browser_app::note_home_address(&state.data_dir, &gateway_api_url);
    let public_viewer_config =
        crate::protected_content_config::load_public_web_viewer_config(&state.data_dir)
            .unwrap_or_else(|error| {
                tracing::warn!(
                    error = ?error,
                    "public web viewer configuration failed closed"
                );
                gateway_public_web_viewer::PublicWebViewerConfig::default()
            });
    let public_viewer_backend: Arc<dyn gateway_public_web_viewer::PublicWebViewerBackend> =
        Arc::new(
            gateway_public_web_viewer_backend::GatewayPublicWebViewerBackend::new(
                state.data_dir.clone(),
                state.provider_registry.clone(),
            ),
        );
    let public_viewer =
        gateway_public_web_viewer::router(public_viewer_config, public_viewer_backend.clone())
            .unwrap_or_else(|error| {
                tracing::warn!(error = ?error, "public web viewer failed closed");
                gateway_public_web_viewer::router(
                    gateway_public_web_viewer::PublicWebViewerConfig::default(),
                    public_viewer_backend,
                )
                .expect("the safe-off public web viewer configuration is valid")
            });
    gateway_routes_with_public_viewer(
        state,
        gateway_api_url,
        #[cfg(unix)]
        key_tasks,
        public_viewer,
    )
}

#[cfg(test)]
fn gateway_router_with_public_viewer(
    state: GatewayState,
    gateway_api_url: String,
    public_viewer: Router,
) -> Router {
    gateway_routes_with_public_viewer(
        state,
        gateway_api_url,
        #[cfg(unix)]
        Default::default(),
        public_viewer,
    )
    .0
}

fn gateway_routes_with_public_viewer(
    state: GatewayState,
    gateway_api_url: String,
    #[cfg(unix)] key_tasks: super::home_lock_gateway::KeyTasks,
    public_viewer: Router,
) -> (Router, HomeServices) {
    let frontdoor = gateway_frontdoor::GatewayFrontDoor::load(&state.data_dir, &gateway_api_url)
        .unwrap_or_default();
    let admission_state = state.clone();
    let user_content = Router::new()
        .route("/", get(serve_public_root))
        .route("/s/:cid", get(redirect_cid_root))
        .route("/s/:cid/", get(serve_cid_root))
        .route("/s/:cid/*path", get(serve_cid_file))
        .route("/content/:cid", get(serve_ipfs_cid_root))
        // A file inside a CID bundle, read by this Home's own app with its token.
        .route("/content/:cid/*path", get(serve_cid_file))
        // IPFS-compatible paths so install.sh can use this gateway like ipfs.io.
        .route("/ipfs/:cid", get(serve_ipfs_cid_root))
        .route("/ipfs/:cid/", get(serve_cid_root))
        .route("/ipfs/:cid/*path", get(serve_cid_file))
        .route("/*path", get(serve_public_site_path))
        .layer(axum::middleware::map_response(sandbox_content_response));

    let routes = Router::new()
        .merge(user_content)
        .route(
            "/api/apps/browser/internet",
            get(gateway_browser_internet::summary).post(gateway_browser_internet::action),
        )
        .route("/healthz", get(healthz))
        .route(
            "/api/auth/evm/challenge",
            post(super::auth_gateway::evm_challenge),
        )
        .route(
            "/api/auth/evm/verify",
            post(super::auth_gateway::evm_verify),
        )
        .route(
            "/api/auth/btc/challenge",
            post(super::auth_gateway::btc_challenge),
        )
        .route(
            "/api/auth/btc/verify",
            post(super::auth_gateway::btc_verify),
        )
        .route(
            "/api/auth/sessions/:session_id/revoke",
            post(super::auth_gateway::revoke_session),
        )
        .route(
            "/api/auth/sessions/sign-out",
            post(super::auth_gateway::sign_out_session),
        );
    #[cfg(unix)]
    let key_routes = Router::new()
        .route("/api/auth/home/lock-status", get(keys::lock_status))
        .route(
            "/api/auth/home/unlock",
            post(keys::unlock).layer(DefaultBodyLimit::max(2048)),
        )
        .route(
            "/api/auth/home/wrap-keys",
            post(keys::unlock).layer(DefaultBodyLimit::max(2048)),
        )
        .route("/api/auth/home/later", post(keys::later))
        .route("/api/auth/home/lock", post(keys::lock))
        .route(
            "/api/auth/home/change-passphrase",
            post(super::home_key_store_gateway::change_passphrase)
                .layer(DefaultBodyLimit::max(40 * 1024)),
        )
        .route(
            "/api/auth/home/key-store",
            post(super::home_key_store_gateway::status),
        )
        .route(
            "/api/auth/home/key-store/turn-on",
            post(super::home_key_store_gateway::turn_on).layer(DefaultBodyLimit::max(2048)),
        )
        .route(
            "/api/auth/home/key-store/turn-off",
            post(super::home_key_store_gateway::turn_off).layer(DefaultBodyLimit::max(2048)),
        )
        .route(
            "/api/auth/home/key-store/unlock",
            post(super::home_key_store_gateway::unlock),
        )
        .merge(super::home_key_store_gateway::opening_routes());
    #[cfg(unix)]
    let routes = routes.merge(key_routes.layer(Extension(key_tasks)));
    #[cfg(unix)]
    let photo_routes = Router::new()
        .route(
            "/api/apps/library/photos",
            get(gateway_photos::photo_months),
        )
        .route(
            "/api/apps/library/photos/part",
            get(gateway_photos::photo_part),
        )
        .route(
            "/api/apps/library/photos/picture",
            get(gateway_photos::photo_picture),
        )
        .route(
            "/api/apps/library/photos/place",
            get(gateway_photos::photo_place),
        )
        .route(
            "/api/apps/library/photos/turn",
            post(gateway_photos::photo_turn).layer(DefaultBodyLimit::max(16 * 1024)),
        );
    #[cfg(unix)]
    let routes = routes.merge(photo_routes);
    #[cfg(test)]
    let routes = routes.merge(gateway_sharing::over_http::routes());
    let routes = routes.merge(gateway_home_connection::routes());
    // The System app still reads and saves through its original URL.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let save_www = post(gateway_home_system_www::save)
        .layer(DefaultBodyLimit::max(crate::carrier_www::LIMIT as usize));
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let save_www = post(|| async { StatusCode::NOT_IMPLEMENTED });
    let routes = routes
        .route(
            "/api/auth/sessions/refresh",
            post(super::auth_gateway::refresh_session),
        )
        .route(
            "/api/auth/passkey/status",
            get(super::auth_gateway::passkey_status),
        )
        .route("/api/auth/passkeys", get(super::auth_gateway::passkey_list))
        .route(
            "/api/auth/recovery/status",
            get(super::auth_gateway::recovery_status),
        )
        .route(
            "/api/auth/recovery/full-export",
            post(super::auth_gateway::full_recovery_bundle_export),
        )
        .route(
            "/api/auth/recovery/kit-saved",
            post(super::auth_gateway::recovery_kit_saved),
        )
        .route(
            "/api/auth/recovery/local-archives/remove",
            post(super::auth_recovery_local::remove_local_recovery_archives),
        )
        .merge(
            Router::new()
                .route(
                    "/api/auth/recovery/full-import",
                    post(super::auth_gateway::full_recovery_bundle_import_upload),
                )
                .route(
                    "/api/auth/owner-recovery/complete",
                    post(super::auth_gateway::owner_recovery_complete_upload),
                )
                .layer(DefaultBodyLimit::max(
                    super::auth_gateway::MAX_RECOVERY_KIT_REQUEST_BYTES,
                ))
                .layer(Extension(Arc::new(tokio::sync::Semaphore::new(2)))),
        )
        .route(
            "/api/auth/passkeys/:proof_binding_id/revoke",
            post(super::auth_gateway::passkey_revoke),
        )
        .route(
            "/api/auth/passkeys/:proof_binding_id/promote-admin",
            post(super::auth_gateway::passkey_promote_admin),
        )
        .route(
            "/api/auth/passkeys/:proof_binding_id/demote-guest",
            post(super::auth_gateway::passkey_demote_guest),
        )
        .route(
            "/api/auth/passkey/register/begin",
            post(super::auth_gateway::passkey_register_begin)
                .layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/api/auth/passkey/register/complete",
            post(super::auth_gateway::passkey_register_complete)
                .layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/api/auth/passkey/add/begin",
            post(super::auth_gateway::passkey_add_begin).layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/api/auth/passkey/add/complete",
            post(super::auth_gateway::passkey_add_complete).layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/api/auth/owner-recovery/begin",
            post(super::auth_gateway::owner_recovery_begin),
        )
        .route(
            "/api/auth/passkey/authenticate/begin",
            post(super::auth_gateway::passkey_authenticate_begin),
        )
        .route(
            "/api/auth/passkey/authenticate/cancel",
            post(super::auth_gateway::passkey_authenticate_cancel),
        )
        .route(
            "/api/auth/passkey/authenticate/complete",
            post(super::auth_gateway::passkey_authenticate_complete)
                .layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/api/auth/wallet-methods",
            get(gateway_wallet_signin::list).layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/api/auth/wallet-methods/begin",
            post(gateway_wallet_signin::method_begin).layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/api/auth/wallet-methods/complete",
            post(gateway_wallet_signin::method_complete).layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/api/auth/wallet/signin/begin",
            post(gateway_wallet_signin::signin_begin).layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/api/auth/wallet/signin/select",
            post(gateway_wallet_signin::select).layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/api/auth/wallet/signin/complete",
            post(gateway_wallet_signin::signin_complete).layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/api/auth/wallet/cancel",
            post(gateway_wallet_signin::cancel).layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/api/auth/passkey-step-up/begin",
            post(passkey_step_up_begin).layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/api/auth/passkey-step-up/complete",
            post(passkey_step_up_complete).layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/api/auth/passkey-step-up/cancel",
            post(passkey_step_up_cancel).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/home/catalog/refresh",
            post(refresh_home_catalog).layer(DefaultBodyLimit::max(1024)),
        )
        .route("/api/home/apps", get(list_home_apps))
        .route(
            "/api/home/apps/install",
            post(install_home_app).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/api/home/apps/remove",
            post(remove_home_app).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/api/home/services/remove",
            post(remove_home_service).layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route(
            "/api/home/publisher-trust/request",
            post(gateway_home_publisher_trust::request).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/home/publisher-trust/waiting",
            post(gateway_home_publisher_trust::waiting).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/home/publisher-trust/claim",
            post(gateway_home_publisher_trust::claim).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/home/publisher-trust/approve",
            post(gateway_home_publisher_trust::approve).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/home/provider-bundles/uninstall",
            post(gateway_home_publisher_trust::uninstall).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/home/publisher-trust/revoke",
            post(gateway_home_publisher_trust::revoke).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/home/publisher-trust/cancel",
            post(gateway_home_publisher_trust::cancel).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/home/cli-mint/request",
            post(home_cli_mint_request).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/home/cli-mint/begin",
            post(home_cli_mint_begin).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/home/cli-mint/approve",
            post(home_cli_mint_approve).layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/api/home/cli-mint/claim",
            post(home_cli_mint_claim).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/home/cli-mint/cancel",
            post(home_cli_mint_cancel).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/home/cli-mint/waiting",
            post(home_cli_mint_waiting).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/browser/session/request",
            post(super::browser_sessions::browser_session_request),
        )
        .route(
            "/api/browser/session/request/:request_id",
            get(super::browser_sessions::browser_session_request_status),
        )
        .route(
            "/api/provider/object/events/stream",
            get(gateway_library_events_stream),
        )
        .route(
            "/api/provider/object/download/raw",
            get(gateway_library_download),
        )
        .route(
            "/api/provider/object/upload",
            put(gateway_library_upload).layer(DefaultBodyLimit::max(MAX_GATEWAY_FILE_SIZE)),
        )
        .route(
            "/api/provider/object/upload/start",
            post(gateway_library_upload_start),
        )
        .route(
            "/api/provider/object/upload/:upload_id/chunk",
            put(gateway_library_upload_chunk)
                .layer(DefaultBodyLimit::max(LIBRARY_UPLOAD_CHUNK_MAX_BYTES)),
        )
        .route(
            "/api/provider/object/upload/:upload_id/finish",
            post(gateway_library_upload_finish),
        )
        .route(
            "/api/provider/object/upload/:upload_id",
            delete(gateway_library_upload_cancel),
        )
        .route("/api/provider/:scheme/:op", post(gateway_provider_proxy))
        .route("/app-catalog.json", get(serve_app_catalog))
        .route("/release.json", get(serve_release_manifest))
        .route("/release-head.json", get(serve_release_head))
        .route("/install.sh", get(serve_install_script))
        .route(
            "/.well-known/elastos/site-head.json",
            get(serve_site_head_document),
        )
        .route(
            "/.well-known/elastos/carrier-bootstrap.json",
            get(gateway_carrier_bootstrap),
        )
        .route("/api/carrier/bootstrap", get(gateway_carrier_bootstrap))
        .route(
            "/api/apps/chat-room/contacts/request",
            post(chat_room_contact_request),
        )
        .route(
            "/api/apps/chat-room/contacts/profile-id",
            post(chat_room_contact_profile_id),
        )
        .route(
            "/api/apps/chat-room/community-presence/request",
            post(chat_room_community_presence_request),
        )
        .route("/artifacts/*path", get(serve_artifact_file))
        .route(
            "/api/apps/assistant/workspace",
            get(gateway_assistant::assistant_workspace_get)
                .put(gateway_assistant::assistant_workspace_put)
                .layer(DefaultBodyLimit::max(
                    gateway_assistant::ASSISTANT_WORKSPACE_MAX_BYTES,
                )),
        )
        .route(
            "/api/apps/assistant/workspace-v2",
            get(gateway_assistant_workspace_v2::get)
                .put(gateway_assistant_workspace_v2::put)
                .layer(DefaultBodyLimit::max(
                    gateway_assistant_workspace_v2::MAX_BYTES,
                )),
        )
        .route(
            "/api/apps/home-agent/workspace",
            get(gateway_home_agent::home_agent_workspace_get)
                .put(gateway_home_agent::home_agent_workspace_put)
                .layer(DefaultBodyLimit::max(
                    gateway_home_agent::HOME_AGENT_WORKSPACE_MAX_BYTES,
                )),
        )
        .route(
            "/api/apps/system/summary",
            get(system_summary_asked)
                .post(system_update_apply)
                .layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route("/api/apps/system/speed", get(system_speed))
        .route("/api/apps/system/storage", get(gateway_storage::read))
        .route("/api/apps/system/storage/cache", get(gateway_storage::check).post(gateway_storage::clear).layer(DefaultBodyLimit::max(128)))
        .route(
            "/api/apps/system/update-background",
            post(gateway_update_notice::set_background).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/api/apps/system/update-channel",
            post(system_source_switch_channel).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/apps/system/appearance/preferences",
            post(system_appearance_preferences_update),
        )
        .route(
            "/api/apps/system/appearance/background-image",
            post(system_background_image_update)
                .delete(system_background_image_reset)
                .layer(DefaultBodyLimit::max(
                    HOME_BACKGROUND_IMAGE_TRANSPORT_MAX_BYTES,
                )),
        )
        .route(
            "/api/apps/system/appearance/background-overlay",
            post(system_background_overlay_update),
        )
        .route(
            "/api/apps/system/access/guest-registration",
            post(system_guest_registration_update),
        )
        .route("/api/apps/system/agents", get(agents_list))
        .route("/api/apps/system/agents/apps", get(agents_apps))
        .route("/api/apps/system/agents/enable", post(agents_enable))
        .route("/api/apps/system/agents/disable", post(agents_disable))
        .route("/api/apps/system/agents/create", post(agents_create))
        .route("/api/apps/system/agents/document", post(agents_document))
        .route("/api/apps/system/agents/screen", post(agents_screen))
        .route("/api/apps/system/agents/retire", post(agents_retire))
        .route("/api/apps/system/agents/rename", post(agents_rename))
        .route(
            "/api/apps/system/agents/exchange-key",
            post(agents_exchange_key),
        )
        .route("/api/apps/system/agents/activate", post(agents_activate))
        .route("/api/apps/system/agents/launch", post(agents_launch))
        .route("/api/apps/system/agents/stop", post(agents_stop))
        .route(
            "/api/apps/system/rights",
            get(gateway_rights::system_rights),
        )
        .route(
            "/api/apps/system/rights/take-back",
            post(gateway_rights::system_rights_take_back),
        )
        .route(
            "/api/apps/system/rights/allow",
            post(gateway_rights::system_rights_allow),
        )
        .route(
            "/api/apps/system/rights/lasts",
            post(gateway_rights::system_rights_lasts),
        )
        .route(
            "/api/apps/system/community",
            get(system_community_membership_get).post(system_community_membership_update),
        )
        .route(
            "/api/apps/system/community/presence",
            get(system_community_presence_get).post(system_community_presence_update),
        )
        .route("/api/apps/system/app-rights", {
            #[cfg(unix)]
            let route = get(gateway_app_rights::read);
            #[cfg(not(unix))]
            let route = get(|| async { StatusCode::NOT_IMPLEMENTED });
            route
        })
        .route("/api/apps/system/app-rights/withdraw", {
            #[cfg(unix)]
            let route = post(gateway_app_rights::take_back).layer(DefaultBodyLimit::max(1024));
            #[cfg(not(unix))]
            let route = post(|| async { StatusCode::NOT_IMPLEMENTED });
            route
        })
        .route("/api/apps/wallet/view", post(wallet_app_view_save))
        .route("/api/apps/wallet/web-access", {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let route = get(gateway_web_access::wallet_read)
                .post(gateway_web_access::wallet_allow)
                .layer(DefaultBodyLimit::max(crate::carrier_www::LIMIT as usize));
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let route = get(|| async { StatusCode::NOT_IMPLEMENTED })
                .post(|| async { StatusCode::NOT_IMPLEMENTED });
            route
        })
        .route("/api/apps/marketplace/web-access", {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let route = get(gateway_web_access::marketplace_read)
                .post(gateway_web_access::marketplace_allow)
                .layer(DefaultBodyLimit::max(crate::carrier_www::LIMIT as usize));
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let route = get(|| async { StatusCode::NOT_IMPLEMENTED })
                .post(|| async { StatusCode::NOT_IMPLEMENTED });
            route
        })
        .route("/api/apps/system/move", {
            #[cfg(unix)]
            let route = get(gateway_person_move::read);
            #[cfg(not(unix))]
            let route = get(|| async { StatusCode::NOT_FOUND });
            route
        })
        .route("/api/apps/system/move/:step", {
            #[cfg(unix)]
            let route = post(gateway_person_move::step);
            #[cfg(not(unix))]
            let route = post(|| async { StatusCode::NOT_FOUND });
            route.layer(DefaultBodyLimit::max(256 * 1024))
        })
        .route(
            "/api/apps/system/number",
            get(gateway_home_number::read)
                .post(gateway_home_number::change)
                .layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/api/apps/system/connections",
            get(gateway_home_connections::read)
                .post(gateway_home_connections::save)
                .layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/api/apps/system/sleep",
            get(gateway_home_sleep::read)
                .post(gateway_home_sleep::save)
                .layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/api/apps/system/identity-key",
            get(gateway_identity_key::read)
                .post(gateway_identity_key::exchange)
                .layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route(
            "/api/apps/system/identity-key/file",
            post(gateway_identity_key::new_file).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/api/apps/system/identity-key/keep",
            post(gateway_identity_key::keep_file).layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route("/api/home/system/carrier-www", save_www.clone())
        .route("/api/apps/system/www-policy", {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let route = save_www.get(gateway_home_system_www::read);
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let route = save_www.get(|| async { StatusCode::NOT_IMPLEMENTED });
            route
        })
        .route(
            "/api/apps/system/ai-provider",
            get(gateway_home_system_ai_provider::system_ai_provider_get)
                .post(gateway_home_system_ai_provider::system_ai_provider_save)
                .delete(gateway_home_system_ai_provider::system_ai_provider_delete),
        )
        .route(
            "/api/apps/system/ai-provider/validate",
            post(gateway_home_system_ai_provider::system_ai_provider_validate),
        )
        .route(
            "/api/apps/system/ai-provider/staged",
            delete(gateway_home_system_ai_provider::system_ai_provider_discard_staged),
        )
        .route(
            "/api/apps/system/approval-lens/revoke",
            post(gateway_home_system_ai_provider::system_approval_lens_revoke),
        )
        .route(
            "/api/apps/system/ai-provider/share",
            post(gateway_home_system_ai_provider::system_ai_provider_share),
        )
        .route(
            "/api/apps/system/ai-provider/limit",
            post(gateway_home_system_ai_provider::system_ai_provider_limit),
        )
        .route(
            "/api/apps/system/wallet/approvals",
            get(system_wallet_approvals),
        )
        .route(
            "/api/apps/system/wallet/managed",
            post(system_wallet_managed_create),
        )
        .route(
            "/api/apps/system/wallet/default",
            post(system_wallet_default_update),
        )
        .route(
            "/api/apps/system/wallet/approvals/:request_id/reject",
            post(system_wallet_approval_reject),
        )
        .route("/api/apps/wallet/wallet/summary", get(wallet_app_summary))
        .route("/api/apps/wallet/wallet/inventory", get(wallet_inventory))
        .route("/api/wallet/prices", get(wallet_prices))
        .route(
            "/api/apps/wallet-walletconnect/internet",
            get(gateway_walletconnect::internet).post(gateway_walletconnect::internet),
        )
        .route(
            "/api/apps/wallet-walletconnect/storage",
            get(gateway_walletconnect::storage)
                .post(gateway_walletconnect::storage)
                .delete(gateway_walletconnect::storage),
        )
        .route(
            "/api/apps/wallet-walletconnect/relay",
            get(gateway_walletconnect::relay),
        )
        .merge(gateway_walletconnect::phone::routes())
        .route("/api/creator/channels", get(creator_channels))
        .route(
            "/api/protected-content/default-pool/connect",
            post(protected_content_default_pool_connect),
        )
        .route("/api/wallet/qr", post(wallet_receive_qr))
        .route(
            "/api/apps/wallet/wallet/managed",
            post(wallet_app_managed_create),
        )
        .route(
            "/api/apps/wallet/wallet/default",
            post(wallet_app_default_update),
        )
        .route(
            "/api/apps/wallet/wallet/accounts/:account_id",
            delete(wallet_app_account_delete).put(wallet_app_account_rename),
        )
        .route(
            "/api/apps/wallet/wallet/accounts/:account_id/recovery-key",
            post(wallet_app_account_recovery_key),
        )
        .route(
            "/api/apps/wallet/wallet/accounts/import-recovery-key",
            post(wallet_app_account_import_recovery_key),
        )
        .route(
            "/api/apps/wallet/wallet/approvals/:request_id/reject",
            post(wallet_app_approval_reject),
        )
        .route(
            "/api/apps/wallet/wallet/approvals/:request_id/approve",
            post(wallet_app_external_approval_approve),
        )
        .route(
            "/api/apps/wallet/wallet/approvals/:request_id/complete",
            post(wallet_app_external_approval_complete),
        )
        .route(
            "/api/apps/wallet/wallet/managed-approvals/:request_id/approve",
            post(wallet_app_managed_approval_approve),
        )
        .route(
            "/api/apps/wallet/wallet/activity/check",
            post(wallet_app_activity_check),
        )
        .route(
            "/api/apps/wallet/wallet/send/review",
            post(wallet_app_send_review),
        )
        .route(
            "/api/apps/wallet/wallet/send",
            post(wallet_app_send_transaction),
        )
        .route(
            "/api/apps/browser/summary",
            get(gateway_browser::browser_app_summary),
        )
        .route(
            "/api/apps/browser/open",
            post(gateway_browser::browser_app_open),
        )
        .route(
            "/api/apps/browser/open/:open_id",
            get(gateway_browser::browser_app_open_status),
        )
        .merge(browser_app_routes())
        .route(
            "/api/apps/browser/profile/reset",
            post(gateway_browser::browser_app_profile_reset),
        )
        .route(
            "/api/apps/browser/pages/:page_id/status",
            get(gateway_browser::browser_app_page_status),
        )
        .route(
            "/api/apps/browser/pages/:page_id/diagnostics",
            get(gateway_browser::browser_app_page_diagnostics),
        )
        .route(
            "/api/apps/browser/pages/:page_id/inspect",
            get(gateway_browser::browser_app_page_inspection_capabilities)
                .post(gateway_browser::browser_app_page_inspect),
        )
        .route(
            "/api/apps/browser/pages/:page_id/operator-requests",
            get(gateway_browser::gateway_browser_operator::pending_admissions)
                .post(gateway_browser::gateway_browser_operator::request_admission),
        )
        .route(
            "/api/apps/browser/pages/:page_id/operator-requests/:id",
            get(gateway_browser::gateway_browser_operator::admission_status)
                .post(gateway_browser::gateway_browser_operator::approve_admission)
                .delete(gateway_browser::gateway_browser_operator::revoke_admission),
        )
        .route(
            "/api/apps/browser/pages/:page_id/operator-requests/:id/inspect",
            post(gateway_browser::gateway_browser_operator::operator_inspect)
                .layer(DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/apps/browser/pages/:page_id/operator-requests/:id/detach",
            post(gateway_browser::gateway_browser_operator::detach_operator),
        )
        .route(
            "/api/apps/browser/pages/:page_id/heartbeat",
            post(gateway_browser::browser_app_page_heartbeat),
        )
        .route(
            "/api/apps/browser/pages/:page_id/input",
            post(gateway_browser::browser_app_page_input)
                .layer(DefaultBodyLimit::max(BROWSER_INPUT_BODY_MAX_BYTES)),
        )
        .route(
            "/api/apps/browser/pages/:page_id/close",
            post(gateway_browser::browser_app_page_close),
        )
        .route(
            "/api/apps/browser/pages/:page_id/webrtc",
            post(gateway_browser::browser_app_page_webrtc),
        )
        .route(
            "/api/apps/browser/wallet/request-accounts",
            post(gateway_browser::browser_app_wallet_request_accounts)
                .options(gateway_browser::browser_app_wallet_cors_preflight),
        )
        .route(
            "/api/apps/browser/wallet/request-signature",
            post(gateway_browser::browser_app_wallet_request_signature)
                .options(gateway_browser::browser_app_wallet_cors_preflight),
        )
        .route(
            "/api/apps/browser/wallet/bridge",
            get(gateway_browser::browser_app_wallet_bridge)
                .options(gateway_browser::browser_app_wallet_cors_preflight),
        )
        .route(
            "/api/apps/browser/wallet/request-transaction",
            post(gateway_browser::browser_app_wallet_request_transaction)
                .options(gateway_browser::browser_app_wallet_cors_preflight),
        )
        .route(
            "/api/apps/browser/wallet/read",
            post(gateway_browser::browser_app_wallet_read)
                .options(gateway_browser::browser_app_wallet_cors_preflight),
        )
        .route(
            "/api/apps/browser/wallet/broadcast-transaction",
            post(gateway_browser::browser_app_wallet_broadcast_transaction)
                .options(gateway_browser::browser_app_wallet_cors_preflight),
        )
        .route(
            "/api/apps/browser/wallet/approvals/:request_id",
            get(gateway_browser::browser_app_wallet_approval_status)
                .options(gateway_browser::browser_app_wallet_cors_preflight),
        )
        .route(
            "/api/apps/home/wallet-connector/evm/link/challenge",
            post(home_wallet_connector_evm_link_challenge),
        )
        .route(
            "/api/apps/home/wallet-connector/evm/link/verify",
            post(home_wallet_connector_evm_link_verify),
        )
        .route(
            "/api/apps/home/wallet-connector/bitcoin/link/challenge",
            post(home_wallet_connector_bitcoin_link_challenge),
        )
        .route(
            "/api/apps/home/wallet-connector/bitcoin/link/verify",
            post(home_wallet_connector_bitcoin_link_verify),
        )
        .route(
            "/api/apps/wallet/wallet/approvals/:request_id/review",
            get(wallet_app_approval_review),
        )
        .route(
            "/api/apps/home/wallet-connector/approvals/:request_id/review",
            post(home_tx_review::<false>),
        )
        .route(
            "/api/apps/home/wallet-connector/approvals/:request_id/confirm",
            post(home_tx_review::<true>),
        )
        .route("/api/apps/home/wallet-question", {
            #[cfg(unix)]
            let route = post(gateway_wallet_service::home_wallet_question);
            #[cfg(not(unix))]
            let route = post(|| async { StatusCode::NOT_IMPLEMENTED });
            route
        })
        .route("/api/apps/home/wallet-question/answer", {
            #[cfg(unix)]
            let route = post(gateway_wallet_service::home_wallet_answer);
            #[cfg(not(unix))]
            let route = post(|| async { StatusCode::NOT_IMPLEMENTED });
            route
        })
        .route(
            "/api/apps/home/wallet-connector/approvals/:request_id/check",
            post(home_wallet_connector_approval_handoff::<true>),
        )
        .route(
            "/api/apps/home/wallet-connector/approvals/:request_id/handoff",
            post(home_wallet_connector_approval_handoff::<false>),
        )
        .route(
            "/api/apps/home/wallet-connector/approvals/:request_id/complete",
            post(home_wallet_connector_approval_complete),
        )
        .route(
            "/api/apps/:wallet_connector/wallet/approvals",
            get(wallet_connector_approvals),
        )
        .route(
            "/api/apps/:wallet_connector/wallet/config",
            get(wallet_connector_config),
        )
        .route(
            "/api/apps/:wallet_connector/wallet/accounts",
            get(wallet_connector_accounts),
        )
        .route(
            "/api/apps/:wallet_connector/wallet/approvals/:request_id/approve",
            post(wallet_connector_approval_approve),
        )
        .route(
            "/api/apps/:wallet_connector/wallet/approvals/:request_id/complete",
            post(wallet_connector_approval_complete),
        )
        .route(
            "/api/apps/home/appearance/preferences",
            post(home_appearance_preferences_update),
        )
        .route("/api/apps/home/summary", get(home_summary))
        .route("/api/apps/home/frame", get(home_v2_frame))
        .route(
            "/api/apps/home/frame/shown",
            post(home_v2_frame_shown).layer(axum::extract::DefaultBodyLimit::max(512)),
        )
        .route("/api/apps/home/press", post(home_v2_press))
        .route(
            "/api/apps/home/frame/change",
            post(home_v2_frame_change).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/apps/home/frame/submit",
            post(home_v2_frame_submit).layer(axum::extract::DefaultBodyLimit::max(
                crate::api::routes::FRAME_SUBMIT_BODY_LIMIT,
            )),
        )
        .route(
            "/api/apps/home/frame/picker",
            post(home_v2_frame_picker).layer(axum::extract::DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/apps/home/frame/press",
            post(home_v2_frame_press).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        // The larger screen of an app, for the person who opened it.
        .route(
            "/api/apps/:app/screen/:part",
            axum::routing::any(gateway_screen::screen).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/apps/home/window-closed",
            post(gateway_screen::window_closed).layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .route(
            "/api/apps/home/screen-news",
            post(gateway_screen::screen_news)
                .layer(DefaultBodyLimit::max(crate::api::screen_routes::NEWS_LIMIT)),
        )
        .route(
            "/api/apps/home/desk",
            get(gateway_home_desk::home_desk_scene).post(gateway_home_desk::home_desk_tell),
        )
        .route("/api/apps/home/frame/question", get(home_app_question))
        .route("/api/apps/home/frame/answer", post(home_app_answer))
        .route("/api/apps/home/frame/picture", get(home_chooser_picture))
        .route("/api/apps/home/events", get(home_events))
        .route("/api/apps/home/events/stream", get(home_events_stream))
        .route(
            "/api/apps/home/state",
            get(home_browser_state_get).post(home_browser_state_update),
        )
        .route(
            "/api/apps/home/search",
            post(gateway_search::home_search)
                .layer(DefaultBodyLimit::max(gateway_search::REQUEST_LIMIT)),
        )
        .route(
            "/api/apps/library/search",
            post(gateway_search::library_search)
                .layer(DefaultBodyLimit::max(gateway_search::REQUEST_LIMIT)),
        )
        .route(
            "/api/apps/home/active-shell",
            get(home_active_shell_get).post(home_active_shell_update),
        )
        .route(
            "/api/apps/home/appearance/background-image",
            get(home_background_image),
        )
        .route("/api/apps/home/film", {
            #[cfg(unix)]
            let route = post(gateway_library_service::home_film).layer(DefaultBodyLimit::max(4096));
            #[cfg(not(unix))]
            let route = post(|| async { StatusCode::NOT_IMPLEMENTED });
            route
        })
        .route(
            "/api/apps/home/runtime/ensure",
            post(home_runtime_ensure).layer(axum::middleware::from_fn(crate::speed::timed)),
        )
        .route(
            "/api/apps/home/launch",
            post(|state, headers, input| async move {
                home_launch(state, headers, input, &crate::setup::detect_platform()).await
            })
            .layer(axum::middleware::from_fn(crate::speed::timed)),
        )
        .route("/api/apps/home/tab", post(gateway_home_tab::home_tab))
        .route(
            "/api/apps/home/tab/copy",
            get(gateway_home_tab::home_tab_copy),
        )
        .route("/api/apps/home/external-link", post(home_external_link))
        .route(
            "/api/apps/home/shared-content/check",
            post(home_shared_content_check),
        )
        .route(
            "/api/apps/home/shared-content/get",
            post(home_shared_content_get),
        )
        .route("/api/apps/home/share-file/look", post(home_share_file_look))
        .route("/api/apps/home/share-file/send", post(home_share_file_send))
        .route("/api/apps/home/share-file/stop", post(home_share_file_stop))
        .route("/api/apps/home/share-file/list", post(home_share_file_list))
        .route(
            "/api/esp/initialize",
            get(esp_descriptor).post(esp_initialize),
        )
        .route("/api/capsules/catalog", get(capsule_catalog))
        .route("/api/capsules/interfaces", get(capsule_interfaces))
        .route("/api/capsules/contracts/audit", get(capsule_contract_audit))
        .route(
            "/api/capsules/interfaces/invoke",
            post(capsule_interface_invoke).layer(Extension(
                gateway_capsule_catalog::new_preparation_owner(&state.data_dir),
            )),
        )
        .route("/api/apps/marketplace/capsules", get(capsules))
        .route(
            "/api/apps/marketplace/capsules/ask-publisher",
            post(capsules),
        )
        .route("/api/apps/marketplace/capsules/install", post(capsules))
        .route("/api/apps/marketplace/capsules/remove", post(capsules))
        .route(
            "/api/apps/marketplace/capsules/remove-service",
            post(capsules),
        )
        .route(
            "/api/apps/marketplace/capsules/remove-webspace",
            post(capsules),
        )
        .route(
            "/api/apps/marketplace/copies",
            get(gateway_owned_copies::owned_copies).post(gateway_owned_copies::owned_copies),
        )
        .route("/api/apps/marketplace/capsules/pass", post(app_pass))
        .route("/api/apps/marketplace/capsules/buy", post(app_pass))
        .route("/api/apps/marketplace/paid-apps", post(paid_apps))
        .route("/api/apps/marketplace/passes", get(passes_on_sale))
        .route("/api/apps/marketplace/passes/channels", post(pass_channels))
        .route("/api/apps/marketplace/passes/sell", post(sell_pass))
        .route(
            "/api/paid-witness",
            post(paid_witness_answer).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/api/apps/marketplace/channels", get(marketplace_channels))
        .route(
            "/api/apps/marketplace/items",
            get(marketplace_catalog_items),
        )
        .route("/api/apps/marketplace/listing", post(marketplace_listing))
        .route(
            "/api/apps/marketplace/pay-tokens",
            get(marketplace_pay_tokens),
        )
        .route(
            "/api/apps/marketplace/channel-access",
            post(marketplace_channel_access),
        )
        .route("/api/apps/inbox/summary", get(inbox_summary))
        .route("/api/apps/inbox/actions", post(inbox_action))
        .route("/api/apps/people/summary", get(people_summary))
        .route("/api/apps/people/discovery", post(people_discovery_update))
        .route(
            "/api/apps/people/discovery/refresh",
            post(people_discovery_refresh),
        )
        .route(
            "/api/apps/people/discovery/requests",
            post(people_discovery_request_create),
        )
        .route(
            "/api/apps/chat-room/presence",
            post(chat_room_presence_heartbeat),
        )
        .route(
            "/api/apps/people/presence",
            get(people_collaboration_presence),
        )
        .route("/api/apps/people/profile", post(people_profile_update))
        .route(
            "/api/apps/people/contacts/remove",
            post(people_contact_remove),
        )
        .route(
            "/api/apps/people/contacts/request",
            post(people_contact_request_create),
        )
        .route("/api/apps/people/contacts/look", post(people_contact_look))
        .route(crate::custody_surface::ROUTE_SUMMARY, get(custody_summary))
        .route(
            crate::custody_surface::ROUTE_SIGNING_KEY,
            post(custody_signing_key_create),
        )
        .route(
            crate::custody_surface::ROUTE_NODE_CARDS_READ,
            post(custody_node_card_read),
        )
        .route(
            crate::custody_surface::ROUTE_NODE_CARDS_FETCH,
            post(custody_node_card_fetch),
        )
        .route(
            crate::custody_surface::ROUTE_LOCAL_NODE,
            post(custody_local_node_include).delete(custody_local_node_remove),
        )
        .route(
            crate::custody_surface::ROUTE_POOL_CHECK,
            post(custody_pool_check),
        )
        .route(
            crate::custody_surface::ROUTE_POOL,
            get(custody_pool_read).post(custody_pool_install),
        )
        .route(
            crate::custody_surface::ROUTE_POOL_VERIFY,
            post(custody_pool_verify),
        )
        .route(
            crate::custody_surface::ROUTE_POOL_ROLLOVER_PREPARE,
            post(custody_rollover_prepare),
        )
        .route(
            crate::custody_surface::ROUTE_POOL_ROLLOVER_CONSENT,
            post(custody_rollover_consent),
        )
        .route(
            crate::custody_surface::ROUTE_POOL_NOTIFY,
            post(custody_pool_notify),
        )
        .route(
            crate::custody_surface::ROUTE_POOL_HEALTH,
            get(custody_pool_health),
        )
        .route(
            crate::custody_surface::ROUTE_POOL_MEMBER_REGISTER,
            post(custody_member_register),
        )
        .route(
            crate::custody_surface::ROUTE_OFFER,
            get(custody_offer_read).post(custody_offer_set),
        )
        .route(
            crate::custody_surface::ROUTE_NODES_FIND,
            post(custody_nodes_find),
        )
        .route(
            crate::custody_surface::ROUTE_NODE_REQUESTS,
            post(custody_node_request_send),
        )
        .route(
            crate::custody_surface::ROUTE_MESSAGES_ENABLE,
            post(custody_messages_enable),
        )
        .route(
            crate::custody_surface::ROUTE_POOLS_KNOWN,
            get(custody_known_pools_read).post(custody_known_pool_add),
        )
        .route(
            crate::custody_surface::ROUTE_POOLS_SERVED,
            get(custody_served_pools_read),
        )
        .route(
            crate::custody_surface::ROUTE_POOL_SERVED,
            delete(custody_served_pool_remove),
        )
        .route(
            crate::custody_surface::ROUTE_POOL_SERVED_PUBLISHER,
            post(custody_served_pool_confirm_publisher),
        )
        .route(
            crate::custody_surface::ROUTE_PUBLIC_IPFS,
            get(creator_public_ipfs_read),
        )
        .route("/api/apps/creator/recovery", get(creator_recovery_status))
        .route(
            "/api/apps/protected-content/fee-replacement",
            post(protected_content_fee_replacement),
        )
        .route("/api/apps/chat-room/summary", get(chat_room_summary))
        .route(
            "/api/apps/chat-room/direct/conversations",
            get(chat_conversations_of_this_home),
        )
        .route(
            "/api/apps/chat-room/direct/conversations/:conversation_id/messages",
            get(chat_direct_conversation_messages),
        )
        .route(
            "/api/apps/chat-room/direct/messages/send",
            post(chat_direct_message_send),
        )
        .route(
            "/api/apps/chat-room/direct/overview",
            get(gateway_room_friends::overview),
        )
        .route(
            "/api/apps/chat-room/direct/quiet-hours",
            post(gateway_room_friends::set_quiet_hours),
        )
        .route(
            "/api/apps/chat-room/direct/conversations/:conversation_id/details",
            get(gateway_room_friends::details),
        )
        .route(
            "/api/apps/chat-room/direct/conversations/:conversation_id/search",
            get(gateway_room_friends::search),
        )
        .route(
            "/api/apps/chat-room/direct/conversations/:conversation_id/mark",
            post(gateway_room_friends::mark),
        )
        .route(
            "/api/apps/chat-room/direct/conversations/:conversation_id/send",
            post(gateway_room_friends::send),
        )
        .route(
            "/api/apps/chat-room/direct/conversations/:conversation_id/files",
            post(gateway_room_friends::keep_file)
                .layer(DefaultBodyLimit::max(gateway_room_friends::MAX_FILE_BYTES)),
        )
        .route(
            "/api/apps/chat-room/direct/conversations/:conversation_id/files/from-library",
            post(gateway_room_friends::keep_library_file),
        )
        .route(
            "/api/apps/chat-room/direct/conversations/:conversation_id/messages/:message_id/files/:file_id",
            get(gateway_room_friends::read_file),
        )
        .route(
            "/api/apps/chat-room/requests/:request_id/approve",
            post(chat_room_request_approve),
        )
        .route(
            "/api/apps/chat-room/requests/:request_id/deny",
            post(chat_room_request_deny),
        )
        .route(
            "/api/apps/chat-room/guests/:session_id/kick",
            post(chat_room_guest_kick),
        )
        .route(
            "/api/apps/chat-room/access-policy",
            post(chat_room_access_policy_update),
        )
        .route(
            "/api/apps/chat-room/members/invite",
            post(chat_room_member_invite),
        )
        .route(
            "/api/apps/chat-room/members/remove",
            post(chat_room_member_remove),
        )
        .route(
            "/api/apps/chat-room/invites/revoke",
            post(chat_room_invite_revoke),
        )
        .route(
            "/api/apps/chat-room/invites/create-link",
            post(chat_room_join_invite_create),
        )
        .route(
            "/api/apps/chat-room/invites/claim",
            post(chat_room_join_invite_claim),
        )
        .route(
            "/api/apps/chat-room/invites/acceptance",
            post(chat_room_join_invite_acceptance),
        )
        .route(
            "/api/apps/chat-room/invites/join",
            post(chat_room_join_invite_join),
        )
        .route(
            "/api/apps/chat-room/session/start",
            post(chat_room_session_start),
        )
        .route(
            "/api/apps/chat-room/session/leave",
            post(room_service_session_leave),
        )
        .route("/api/apps/chat-room/poll", post(room_service_poll))
        .route(
            "/api/apps/chat-room/find",
            post(gateway_chat_find::chat_room_find)
                .layer(DefaultBodyLimit::max(gateway_chat_find::REQUEST_LIMIT)),
        )
        .route(
            "/api/apps/chat-room/objects/send",
            post(room_service_objects_send),
        )
        .route(
            "/api/apps/chat-room/attach-library",
            post(chat_room_attach_library),
        )
        .route(
            "/api/apps/chat-room/upload/start",
            post(room_service_upload_start),
        )
        .route(
            "/api/apps/chat-room/upload/:upload_id/chunk",
            post(room_service_upload_chunk),
        )
        .route(
            "/api/apps/chat-room/upload/:upload_id/finish",
            post(room_service_upload_finish),
        )
        .route(
            "/api/apps/chat-room/attachments/:attachment_id",
            get(room_service_attachment_get),
        )
        .route(
            "/api/viewers/:viewer/library",
            get(super::viewer_gateway::viewer_library_summary),
        )
        .route(
            "/api/viewers/:viewer/content/:capsule",
            get(super::viewer_gateway::viewer_content),
        )
        .route(
            "/api/viewers/:viewer/launch/output/:name",
            get(super::viewer_gateway::viewer_launch_output),
        )
        .route(
            "/api/viewers/:viewer/launch/content/*path",
            get(super::viewer_gateway::viewer_launch_content),
        )
        .route(
            "/api/apps/home/launch/resident",
            post(super::viewer_gateway::home_launch_resident),
        )
        .route(
            "/api/apps/home/launch/open",
            post(super::viewer_gateway::home_launch_content),
        )
        .route(
            "/api/home/launch/content",
            post(super::viewer_gateway::home_launch_content),
        )
        .route(
            "/launch/:id/page/*path",
            get(super::browser_capsules::serve_launch_page),
        )
        .route(
            "/api/viewers/:viewer/opened-file",
            get(super::viewer_gateway::viewer_opened_file),
        )
        .route(
            "/api/viewers/:viewer/opened-file/content",
            get(super::viewer_gateway::viewer_opened_file_content),
        )
        .route(
            "/api/viewers/:viewer/library-object",
            get(super::viewer_gateway::viewer_library_object_get),
        )
        .route(
            "/api/viewers/:viewer/storage/:capsule/:scope/:name",
            get(super::viewer_gateway::viewer_storage_get)
                .put(super::viewer_gateway::viewer_storage_put),
        )
        .route("/home", get(super::browser_capsules::redirect_home_root))
        .route(HOME_ROUTE, get(super::browser_capsules::serve_home_index))
        .route(
            "/home/*path",
            get(super::browser_capsules::serve_home_asset),
        )
        .route(
            "/apps/home",
            get(super::browser_capsules::redirect_home_root),
        )
        .route(
            "/apps/home/",
            get(super::browser_capsules::redirect_home_root),
        )
        .route(
            "/apps/:app",
            get(super::browser_capsules::serve_browser_app_root),
        )
        .route(
            "/apps/:app/",
            get(super::browser_capsules::serve_browser_app_index),
        )
        .route(
            "/apps/:app/*path",
            get(super::browser_capsules::serve_browser_app_asset),
        )
        .with_state(state.clone())
        // Innermost, so each request already has the route it matched.
        .layer(axum::middleware::from_fn_with_state(
            state.data_dir.clone(),
            refuse_saves_after_a_move,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.data_dir.clone(),
            gateway_guest_saves::refuse_guest_saves,
        ))
        .layer(Extension(ReleaseReadGate::new()));
    // Home's own services answer apps with the same functions as Home's pages.
    #[cfg(unix)]
    let services = HomeServices::new(routes.clone(), &state);
    #[cfg(not(unix))]
    let services = ();
    let app = routes
        .layer(axum::middleware::from_fn(refuse_content_api_resources))
        .layer(axum::middleware::from_fn_with_state(
            admission_state,
            gateway_frontdoor::gateway_admission,
        ))
        .layer(Extension(frontdoor))
        .layer(axum::middleware::from_fn(
            |request: axum::extract::Request, next: axum::middleware::Next| async move {
                let keys = request.uri().path().starts_with("/api/auth/home/");
                let mut response = next.run(request).await;
                if keys {
                    response
                        .headers_mut()
                        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
                }
                response
            },
        ));
    // The public viewer has its own admission and never sees a Home session.
    let app = Router::new()
        .nest("/public/viewer", public_viewer)
        .merge(app);
    (app, services)
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

include!("gateway_models.rs");

/// This Home's identity, as Home gave it to a Runtime that it started. `None`
/// in the process that holds the identity itself.
pub(crate) fn identity_home_gave() -> Option<String> {
    std::env::var_os(HOME_LAUNCH_TRUSTED_SIGNER_DID_ENV)
        .and_then(|value| value.into_string().ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub(in crate::api::gateway) fn load_existing_gateway_runtime_did(
    data_dir: &std::path::Path,
) -> Option<String> {
    if let Some(did) = identity_home_gave() {
        return Some(did);
    }

    elastos_identity::existing_runtime_did(data_dir)
        .ok()
        .filter(|did| !did.trim().is_empty())
}

#[derive(Debug, Clone, Deserialize)]
struct GatewayRuntimeCoords {
    api_url: String,
    attach_secret: String,
}

#[derive(Debug, Deserialize)]
struct GatewayAttachResponse {
    token: String,
}

fn load_home_runtime_coords(data_dir: &std::path::Path) -> Option<GatewayRuntimeCoords> {
    let path = crate::runtime_control::home_runtime_coord_path(data_dir);
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[path = "gateway_error_text.rs"]
mod error_text;
#[cfg(test)]
use error_text::gateway_provider_error_tuple;
pub(super) use error_text::{gateway_error_text, gateway_shown_text};
use error_text::{
    gateway_internal_error, gateway_private_error_text, gateway_provider_error_response,
    gateway_provider_error_status, helper_failure_text,
};

fn wallet_locked_conflict() -> (StatusCode, String) {
    (
        StatusCode::CONFLICT,
        say!("server.wallet_is_closed_open_home_keys_to_see_why").into(),
    )
}

pub(super) fn wallet_locked_response(err: &anyhow::Error) -> Option<Response> {
    err.is::<WalletLockedError>()
        .then(|| wallet_locked_conflict().into_response())
}

/// The response for a held-root write that refused because the person's
/// record is kept in another Runtime's store and this Runtime holds no
/// protection for the object. `home_state_write_error` puts a path context on
/// top of the refusal, so this looks through the whole cause chain.
pub(super) fn protected_record_kept_elsewhere_response(err: &anyhow::Error) -> Option<Response> {
    let kept = protected_record_kept_elsewhere(err)?;
    Some((StatusCode::FORBIDDEN, kept).into_response())
}

fn protected_record_kept_elsewhere(err: &anyhow::Error) -> Option<String> {
    let mut causes = err.chain();
    let kept = causes.find(|cause| cause.is::<crate::auth::ProtectedRecordKeptElsewhere>());
    kept.map(ToString::to_string)
}

fn system_error_response(err: anyhow::Error) -> Response {
    if let Some(response) = wallet_locked_response(&err) {
        return response;
    }
    if let Some(response) = gateway_walletconnect::consent_conflict_response(&err) {
        return response;
    }
    if let Some(response) = protected_record_kept_elsewhere_response(&err) {
        return response;
    }
    if let Some(text) = gateway_home_system::home_appearance_preference_request_message(&err) {
        return (StatusCode::BAD_REQUEST, text.to_string()).into_response();
    }
    if let Some(text) = gateway_home_system_ai_provider::ai_provider_request_message(&err) {
        return (StatusCode::BAD_REQUEST, text.to_string()).into_response();
    }
    let text = err.to_string();
    let status = if text.contains("home launch token")
        || text.contains("admin passkey required")
        || text == SIGN_IN_WITH_PASSKEY
        || text.contains("proof-bound passkey session required")
        || text.contains("fresh passkey")
        || text.contains("passkey step-up")
    {
        StatusCode::FORBIDDEN
    } else if text.contains("model retirement pending")
        || text.contains("model activation pending")
        || text.contains("selection_unavailable")
        || text == CONFIRM_IN_HOME_FIRST
    {
        StatusCode::CONFLICT
    } else if (text.contains("wallet") || text.contains("linked account"))
        && text.contains("not found")
    {
        // Also what another person of this Home has: it is not there for this one.
        StatusCode::NOT_FOUND
    } else if text.contains("nickname must")
        || text.contains("missing")
        || text.contains("background image")
        || text.contains("wallet connector")
        || text.contains("WalletConnect connector")
        || text.contains("approval method")
        || text.contains("built-in wallet request")
        || text.contains("share terms")
        || text.contains("hosted connection is required")
    {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, gateway_error_text("system", &err)).into_response()
}

fn home_error_response(err: anyhow::Error) -> Response {
    if let Some(response) = protected_record_kept_elsewhere_response(&err) {
        return response;
    }
    let profile_required = gateway_home_system::profile_required_message(&err);
    let appearance_request = gateway_home_system::home_appearance_preference_request_message(&err);
    let text = profile_required
        .map(str::to_string)
        .or_else(|| appearance_request.map(str::to_string))
        .unwrap_or_else(|| err.to_string());
    let shown = gateway_shown_text("home", text.clone(), &err);
    if text.contains("home launch token")
        || text.contains("gateway identity")
        || text.contains("Home browser request")
        || text.contains("conflicting Home launch-token")
        || text.contains("browser request has")
        || text.contains("auth session grant is not authorized")
        || text.contains("auth session is not active")
        || text.contains("auth session not found")
        || text.contains("duplicate Cookie headers")
        || text.contains("invalid Cookie header")
        || (text.starts_with("duplicate ") && text.ends_with(" cookies"))
        || text.contains("request Host header is")
    {
        return (StatusCode::FORBIDDEN, shown).into_response();
    }
    if text.contains("admin passkey required") {
        return (StatusCode::FORBIDDEN, shown).into_response();
    }
    if text.contains("share terms") || text.contains("hosted connection is required") {
        return (StatusCode::BAD_REQUEST, shown).into_response();
    }
    if profile_required.is_some()
        || text == crate::collaboration_release_network::COMMUNITY_LEFT_DETAIL
    {
        return (StatusCode::CONFLICT, shown).into_response();
    }
    if appearance_request.is_some() {
        return (StatusCode::BAD_REQUEST, shown).into_response();
    }
    let status = if text.contains("service access request delivery failed: service offer")
        || text.contains("service access request delivery failed: only Browser Exit")
    {
        StatusCode::BAD_REQUEST
    } else if text.contains("people discovery delivery failed")
        || text.contains("service access request delivery failed")
    {
        StatusCode::SERVICE_UNAVAILABLE
    } else if text.contains("service access request")
        || text.contains("service offer")
        || text.contains("provider grant")
        || text.contains("configured remote Exit grants")
    {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, shown).into_response()
}

// The joined Browser proof is an example the Apple Silicon gate runs.
// `cargo test`, including `--all-features`, does not execute it.
#[cfg(all(
    feature = "browser-vm-joined-launch",
    target_os = "macos",
    target_arch = "aarch64"
))]
#[path = "gateway_tests/browser_vm_joined_launch.rs"]
pub mod browser_vm_joined_launch;

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod buyer_gateway_policy_tests {
    use super::*;

    struct CustodyUiEnvRestore(Option<std::ffi::OsString>);

    impl CustodyUiEnvRestore {
        fn clear() -> Self {
            let previous = std::env::var_os("ELASTOS_CUSTODY_UI");
            std::env::remove_var("ELASTOS_CUSTODY_UI");
            Self(previous)
        }
    }

    impl Drop for CustodyUiEnvRestore {
        fn drop(&mut self) {
            if let Some(previous) = self.0.take() {
                std::env::set_var("ELASTOS_CUSTODY_UI", previous);
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn custody_capsule_visibility_matches_home_ownership() {
        let _custody_ui = CustodyUiEnvRestore::clear();
        assert!(!custody_capsule_visible(false, false, false, false));
        assert!(custody_capsule_visible(true, false, false, false));
        assert!(custody_capsule_visible(false, true, false, false));
        assert!(custody_capsule_visible(false, false, true, false));
        assert!(custody_capsule_visible(false, false, false, true));

        let data_dir = tempfile::tempdir().unwrap();
        assert!(!capsule_is_offered(data_dir.path(), "custody"));
        for capsule in ["creator", "elacity-player", "elacity-reader"] {
            assert!(capsule_is_offered(data_dir.path(), capsule));
        }

        let corrupt = tempfile::tempdir().unwrap();
        let protected = corrupt.path().join("protected-content");
        std::fs::create_dir(&protected).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&protected, std::fs::Permissions::from_mode(0o700)).unwrap();
        let served = protected.join(crate::custody_consent::SERVED_POOLS_FILE);
        std::fs::write(&served, b"{not-json").unwrap();
        std::fs::set_permissions(&served, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(
            capsule_is_offered(corrupt.path(), "custody"),
            "corrupt custody state must keep Custody visible for repair"
        );

        let legacy_grants = tempfile::tempdir().unwrap();
        let protected = legacy_grants.path().join("protected-content");
        std::fs::create_dir(&protected).unwrap();
        std::fs::set_permissions(&protected, std::fs::Permissions::from_mode(0o700)).unwrap();
        let served = protected.join(crate::custody_consent::SERVED_POOLS_FILE);
        std::fs::write(
            &served,
            br#"{"schema":"elastos.protected-content.custody-served-pools/v2","entries":{},"replica_grant_owners":["did:example:legacy-owner"]}"#,
        )
        .unwrap();
        std::fs::set_permissions(&served, std::fs::Permissions::from_mode(0o600)).unwrap();
        let before = std::fs::read(&served).unwrap();
        assert!(!capsule_is_offered(legacy_grants.path(), "custody"));
        assert_eq!(
            std::fs::read(&served).unwrap(),
            before,
            "a visibility read must not migrate legacy replica grants"
        );

        let unreadable = tempfile::tempdir().unwrap();
        let data_file = unreadable.path().join("data-file");
        std::fs::write(&data_file, b"not a data directory").unwrap();
        assert!(
            capsule_is_offered(&data_file, "custody"),
            "unreadable installation state must keep Custody visible for repair"
        );
    }
}

#[cfg(test)]
mod public_web_viewer_gateway_tests {
    use super::*;

    use axum::body::{to_bytes, Body};
    use axum::http::{Method, Request};
    use k256::ecdsa::SigningKey;
    use serde_json::{json, Value};
    use sha3::Keccak256;
    use tower::ServiceExt as _;

    const ORIGIN: &str = "https://base.ela.city";
    const MINT: &str = "1111111111111111111111111111111111111111111111111111111111111111";

    fn test_state(data_dir: &FsPath) -> GatewayState {
        GatewayState {
            provider_registry: None,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(OnceLock::new()),
            cache_dir: data_dir.to_path_buf(),
            data_dir: data_dir.to_path_buf(),
        }
    }

    fn wallet_key(byte: u8) -> (SigningKey, String) {
        let key = SigningKey::from_bytes((&[byte; 32]).into()).unwrap();
        let point = key.verifying_key().to_encoded_point(false);
        let wallet = format!(
            "0x{}",
            hex::encode(&Keccak256::digest(&point.as_bytes()[1..])[12..])
        );
        (key, wallet)
    }

    fn sign(key: &SigningKey, message: &str) -> String {
        let hash = elastos_runtime::auth::ethereum_signed_message_hash(message.as_bytes());
        let (signature, recovery_id) = key.sign_prehash_recoverable(&hash).unwrap();
        let mut bytes = signature.to_bytes().to_vec();
        bytes.push(recovery_id.to_byte() + 27);
        format!("0x{}", hex::encode(bytes))
    }

    fn request(method: Method, uri: &str, origin: Option<&str>, body: Value) -> Request<Body> {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "localhost:61180");
        if let Some(origin) = origin {
            request = request.header("origin", origin);
        }
        request
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap()
    }

    async fn json_body(response: Response) -> Value {
        let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn safe_off_mount_is_hidden_and_home_health_is_unchanged() {
        let data = tempfile::tempdir().unwrap();
        let app = gateway_router_with_api_url(
            test_state(data.path()),
            "http://localhost:61180".to_string(),
        );
        for (method, path) in [
            (Method::GET, "/public/viewer/health"),
            (Method::POST, "/public/viewer/siwe/challenge"),
            (Method::POST, "/public/viewer/custody/prepare"),
        ] {
            let response = app
                .clone()
                .oneshot(request(method, path, None, json!({})))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
            assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        }
        let health = app
            .oneshot(request(Method::GET, "/healthz", None, json!({})))
            .await
            .unwrap();
        assert_eq!(health.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn custody_routes_bypass_only_viewer_admission_and_close_revokes_reads() {
        let data = tempfile::tempdir().unwrap();
        let config = gateway_public_web_viewer::PublicWebViewerConfig {
            enabled: true,
            allowed_web_origins: vec![ORIGIN.to_string()],
            ..gateway_public_web_viewer::PublicWebViewerConfig::default()
        };
        let backend = gateway_public_web_viewer::tests::MockBackend::new(true);
        let public_viewer = gateway_public_web_viewer::router(config, backend).unwrap();
        let app = gateway_router_with_public_viewer(
            test_state(data.path()),
            "http://localhost:61180".to_string(),
            public_viewer,
        );
        let (key, wallet) = wallet_key(24);
        let challenge = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/public/viewer/siwe/challenge",
                Some(ORIGIN),
                json!({ "wallet": wallet }),
            ))
            .await
            .unwrap();
        assert_eq!(challenge.status(), StatusCode::OK);
        let challenge = json_body(challenge).await;
        let message = challenge["message"].as_str().unwrap();
        let verified = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/public/viewer/siwe/verify",
                Some(ORIGIN),
                json!({ "message": message, "signature": sign(&key, message) }),
            ))
            .await
            .unwrap();
        assert_eq!(verified.status(), StatusCode::OK);
        let session = json_body(verified).await["token"]
            .as_str()
            .unwrap()
            .to_string();
        let with_session = |mut request: Request<Body>| {
            request
                .headers_mut()
                .insert(AUTHORIZATION, format!("Bearer {session}").parse().unwrap());
            request
        };

        let health = app
            .clone()
            .oneshot(request(
                Method::GET,
                "/public/viewer/health",
                Some(ORIGIN),
                json!({}),
            ))
            .await
            .unwrap();
        assert_eq!(health.status(), StatusCode::OK);

        let evil = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/public/viewer/custody/prepare",
                Some("https://evil.example"),
                json!({ "wallet": wallet, "mint_id": MINT }),
            ))
            .await
            .unwrap();
        assert_eq!(evil.status(), StatusCode::FORBIDDEN);

        let prepared = app
            .clone()
            .oneshot(with_session(request(
                Method::POST,
                "/public/viewer/custody/prepare",
                Some(ORIGIN),
                json!({ "wallet": wallet, "mint_id": MINT }),
            )))
            .await
            .unwrap();
        assert_eq!(prepared.status(), StatusCode::OK);
        let prepared = json_body(prepared).await;
        let signing_message = prepared["signing_message"].as_str().unwrap();
        let opened = app
            .clone()
            .oneshot(with_session(request(
                Method::POST,
                "/public/viewer/custody/open",
                Some(ORIGIN),
                json!({
                    "prepare_id": prepared["prepare_id"],
                    "signature": sign(&key, signing_message),
                }),
            )))
            .await
            .unwrap();
        assert_eq!(opened.status(), StatusCode::OK);
        let opened = json_body(opened).await;
        let token = opened["token"].as_str().unwrap();

        let object = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/public/viewer/object/{MINT}/2"))
                    .header("host", "localhost:61180")
                    .header("origin", ORIGIN)
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(object.status(), StatusCode::OK);
        assert_eq!(object.headers()[CACHE_CONTROL], "no-store");
        assert_eq!(object.headers()["x-content-type-options"], "nosniff");
        assert_eq!(to_bytes(object.into_body(), 64).await.unwrap(), "chunk-2");

        let media = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/public/viewer/media/{MINT}?part=init"))
                    .header("host", "localhost:61180")
                    .header("origin", ORIGIN)
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header(RANGE, "bytes=1-3")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(media.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(media.headers()[CONTENT_RANGE], "bytes 1-3/8");
        assert_eq!(to_bytes(media.into_body(), 64).await.unwrap(), "bcd");

        let home_cross_origin = app
            .clone()
            .oneshot(request(
                Method::GET,
                "/api/apps/marketplace/catalog",
                Some(ORIGIN),
                json!({}),
            ))
            .await
            .unwrap();
        assert_eq!(home_cross_origin.status(), StatusCode::FORBIDDEN);

        let close = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/public/viewer/custody/close")
                    .header("host", "localhost:61180")
                    .header("origin", ORIGIN)
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(close.status(), StatusCode::NO_CONTENT);
        let revoked = app
            .oneshot(
                Request::builder()
                    .uri(format!("/public/viewer/object/{MINT}/2"))
                    .header("host", "localhost:61180")
                    .header("origin", ORIGIN)
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(revoked.status(), StatusCode::UNAUTHORIZED);
    }
}

#[cfg(test)]
#[path = "gateway_browser_tests.rs"]
mod gateway_browser_tests;
#[cfg(test)]
#[path = "gateway_tests/mod.rs"]
// P2-11 step 6: tests that write state Windows refuses are cfg(unix); the
// fixtures only they use are unused in the Windows test build.
#[cfg_attr(not(unix), allow(dead_code, unused_imports))]
pub(in crate::api) mod gateway_tests;

#[cfg(all(test, unix))]
pub(crate) use gateway_home_token::issue_home_launch_token_for_auth_grant as test_app_token;
#[cfg(all(test, unix))]
pub(crate) use gateway_tests::provider_install::{
    approve_bundle_for_start_test, bundle_card_for_start_test, decide_bundle_for_start_test,
    provider_lifecycle_for_start_test,
};

#[cfg(test)]
#[cfg(unix)]
#[tokio::test]
async fn marketplace_checks_the_announced_app_before_install() -> anyhow::Result<()> {
    use crate::carrier::{self, CarrierGossipProvider, CarrierNode};
    use elastos_runtime::provider::Provider;
    use serde_json::{json, Value};
    use std::fs;
    use tower::ServiceExt;
    type Home = (tempfile::TempDir, CarrierNode, Router, String);
    async fn home() -> anyhow::Result<Home> {
        let app = MARKETPLACE_CAPSULE_ID;
        let person = gateway_tests::r8d_passkey_rows::passkey_person(app);
        let dir = person.parent.path();
        let (key, did) = elastos_identity::load_existing_did(dir)?;
        let peer = carrier::start_isolated_carrier_node_with_registry(&key, &did, dir.into(), None)
            .await?;
        let state = GatewayState {
            data_dir: dir.into(),
            cache_dir: dir.into(),
            carrier_endpoint: Some(peer.endpoint.clone()),
            ..person.child_state()
        };
        let token = issue_home_projection_launch_token_with_context(dir, app, app, &person.ctx)?;
        Ok((person.parent, peer, gateway_router(state), token))
    }
    async fn call(home: &Home, path: &str, body: Value, status: u16) -> anyhow::Result<Value> {
        let request = axum::http::Request::builder()
            .method(if path.is_empty() { "GET" } else { "POST" })
            .uri(format!("/api/apps/marketplace/capsules{path}"))
            .header("host", "localhost")
            .header("origin", "null")
            .header("x-elastos-home-token", home.3.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(body.to_string()))?;
        let response = home.2.clone().oneshot(request).await?;
        assert_eq!(response.status(), status);
        let bytes = axum::body::to_bytes(response.into_body(), 131072).await?;
        Ok(serde_json::from_slice(&bytes)?)
    }
    let (publisher, buyer) = (home().await?, home().await?);
    let (a, b, first, second) = (publisher.0.path(), buyer.0.path(), &publisher.1, &buyer.1);
    let components = br#"{"external":{},"profiles":{}}"#;
    fs::write(b.join("components.json"), components)?;
    let port = first.endpoint.bound_sockets()[0].port();
    second.memory_lookup.add_endpoint_info(
        iroh::EndpointAddr::new(first.endpoint.id()).with_ip_addr(([127, 0, 0, 1], port).into()),
    );
    let gossip = CarrierGossipProvider::new(second.gossip_state.clone());
    let topic = "__elastos_internal/marketplace-capsules-v1";
    gossip.send_raw(&json!({"op":"gossip_join_peers","topic":topic,"peers":[first.endpoint.id().to_string()]})).await?;
    let empty = call(&buyer, "", Value::Null, 200).await?;
    assert_eq!(empty["capsules"], json!([]));
    for op in "gossip_leave gossip_join gossip_join_exact gossip_rejoin".split_whitespace() {
        let result = gossip.send_raw(&json!({"op":op,"topic":topic})).await?;
        assert_eq!(result["code"], "reserved_topic");
    }
    let drafts = a.join("marketplace-drafts");
    let (app, provider) = (drafts.join("app"), drafts.join("provider"));
    for folder in [&provider, &app] {
        fs::create_dir_all(folder)?;
    }
    fs::write(provider.join("tool"), b"fixture")?;
    fs::write(provider.join("capsule.json"), json!({"schema": "elastos.capsule/v1","version": "0.1.0","name": "notes-service",
        "role":"provider","type":"native-provider","execution":"native-provider","runtime_abi":"elastos.provider-stdio/v1",
        "entrypoint":"tool","provides":"elastos://acme-notes/*","authority":{"reason":"Read notes","audit_events":["notes.read"],
        "capabilities":[{"resource":"elastos://acme-notes/*","actions":["read"],"operations":["get"]}],
        "rights": [{"id": "storage","rules": ["Store notes"]}]}}).to_string())?;
    let pin = crate::stage_cmd::bundle_cid(&provider)?;
    let mut m: Value =
        serde_json::from_str(&crate::runtime::tests::component_manifest_json("notes"))?;
    elastos_common::name_app_interfaces_in(&mut m);
    m["asks"] = json!([{"resource":"elastos://acme-notes/*","actions":["read"]}]);
    let plain = m.to_string();
    m["requires"] = json!([{"name":"notes-service","kind":"capsule","cid":pin}]);
    fs::write(app.join("capsule.json"), m.to_string())?;
    let wat = include_str!("../../../../tests/fixtures/components/v2-resident.wat");
    fs::write(app.join("app.component.wasm"), wat::parse_str(wat)?)?;
    let publish = |app: &FsPath| {
        let holder = crate::carrier::public_key_to_did(&first.endpoint.id())?;
        crate::marketplace_capsule_publish::publish_signed_third_party_bundle(a, holder, app)
    };
    let refused = publish(&app).err().unwrap().to_string();
    assert!(
        refused.contains("Publish notes-service first. A helper program cannot come along"),
        "{refused}"
    );
    assert!(!app.join("record.json").exists());
    assert!(!a.join("marketplace-published-capsules.json").exists());
    // A publisher's Home without this rule offers it all the same.
    let key = crate::publisher_key::open_publisher_key(a)?;
    let signed = crate::publisher_key::sign_bundle(a, &app, None)?;
    let with_helper = signed.cid;
    let slots = a.join("marketplace-published");
    fs::create_dir_all(slots.join(&with_helper))?;
    for file in ["capsule.json", "app.component.wasm", "record.json"] {
        fs::copy(app.join(file), slots.join(&with_helper).join(file))?;
    }
    let seal = slots.join(format!("{with_helper}.sig.json"));
    fs::copy(signed.signature_file, &seal)?;
    fs::write(slots.join(format!("{with_helper}.notice")), b"{}")?;
    let helper = crate::publisher_key::sign_bundle(a, &provider, None)?;
    assert_eq!(helper.cid, pin);
    fs::create_dir_all(slots.join(&pin))?;
    for file in ["capsule.json", "tool"] {
        fs::copy(provider.join(file), slots.join(&pin).join(file))?;
    }
    fs::copy(helper.signature_file, slots.join(format!("{pin}.sig.json")))?;
    fs::write(slots.join(format!("{pin}.notice")), b"{}")?;
    fs::write(app.join("capsule.json"), plain)?;
    // A developer publishes what the build made, or an app that they signed
    // before. Both are the same offer, and the folder stays as it is.
    fs::remove_file(app.join("record.json"))?;
    // A publish that was killed left its private copy here.
    let left = slots.join(".publish-killed/app");
    fs::create_dir_all(&left)?;
    fs::copy(
        app.join("app.component.wasm"),
        left.join("app.component.wasm"),
    )?;
    // Two at once do not take each other's copy away.
    let (unsigned, twin) = std::thread::scope(|both| {
        let twin = both.spawn(|| publish(&app));
        (publish(&app), twin.join().unwrap())
    });
    let unsigned = unsigned?;
    assert_eq!(unsigned.bundle_cid(), twin?.bundle_cid());
    assert!(!app.join("record.json").exists());
    let sealed = crate::publisher_key::sign_bundle(a, &app, None)?;
    assert_eq!(unsigned.bundle_cid(), sealed.cid);
    let published = json!(publish(&app)?);
    assert_eq!(published["payload"]["bundle_cid"], sealed.cid);
    // Another app under the same version is refused, and its folder stays too.
    let changed = drafts.join("changed");
    fs::create_dir_all(&changed)?;
    fs::copy(
        app.join("app.component.wasm"),
        changed.join("app.component.wasm"),
    )?;
    let mut other: Value = serde_json::from_slice(&fs::read(app.join("capsule.json"))?)?;
    other["description"] = json!("Changed under the same version");
    fs::write(changed.join("capsule.json"), other.to_string())?;
    let stored = || -> anyhow::Result<_> {
        let names = fs::read_dir(&slots)?.map(|entry| Ok(entry?.file_name()));
        let mut names: Vec<_> = names.collect::<anyhow::Result<_>>()?;
        names.sort_unstable();
        let offers = fs::read(a.join("marketplace-published-capsules.json"))?;
        Ok((names, offers))
    };
    let before = stored()?;
    let refused = publish(&changed).err().unwrap().to_string();
    assert_eq!(
        refused,
        "Publish a newer app version: raise `version` in capsule.json and build again"
    );
    assert!(!changed.join("record.json").exists());
    // Home neither keeps nor offers what it refused. A name that some computers
    // cannot store is refused before the catalog has the app.
    assert_eq!(stored()?, before);
    other["version"] = json!("0.2.0");
    fs::write(changed.join("capsule.json"), other.to_string())?;
    fs::write(changed.join("a:b"), b"x")?;
    let catalog =
        || fs::read(elastos_common::localhost::publisher_root_path(a).join("app-catalog.json"));
    let listed_before = catalog()?;
    let refused = publish(&changed).err().unwrap().to_string();
    assert_eq!(refused, "published bundle path is not allowed");
    assert_eq!(stored()?, before);
    assert_eq!(catalog()?, listed_before);
    fs::remove_file(changed.join("a:b"))?;
    // A link is refused, and so is an app that another publisher has signed.
    // Its record stays as it is.
    std::os::unix::fs::symlink("capsule.json", changed.join("link"))?;
    assert!(publish(&changed).is_err());
    fs::remove_file(changed.join("link"))?;
    crate::publisher_key::sign_bundle(b, &changed, None)?;
    let theirs = fs::read(changed.join("record.json"))?;
    let refused = publish(&changed).err().unwrap().to_string();
    assert!(
        refused.starts_with("bundle_record_creator_mismatch"),
        "{refused}"
    );
    assert_eq!(fs::read(changed.join("record.json"))?, theirs);
    // Neither an offer nor a refusal leaves a private copy behind.
    for left in fs::read_dir(&slots)? {
        let left = left?.file_name().into_string().unwrap();
        assert!(!left.starts_with('.'), "{left}");
    }
    crate::carrier::record_published_bundle(a, &with_helper)?;
    crate::carrier::record_published_bundle(a, &pin)?;
    let cid = crate::stage_cmd::bundle_cid(&app)?;
    assert!(fs::read_to_string(a.join("marketplace-published-capsules.json"))?.contains(&cid));
    let sender = CarrierGossipProvider::new(first.gossip_state.clone());
    let mut forged = published.clone();
    forged["payload"]["name"] = json!("fake");
    let frame = json!({"op":"gossip_send","topic":topic,"message":forged.to_string()});
    assert_eq!(sender.send_raw(&frame).await?["status"], "ok");
    let frame = json!({"op":"gossip_send","topic":topic,"message":published.to_string()});
    assert_eq!(sender.send_raw(&frame).await?["status"], "ok");
    let bad = call(&buyer, "/install", forged, 400).await?;
    assert_eq!(bad["code"], "invalid_announcement");
    let mut rows = json!([]);
    for _ in 0..12 {
        tokio::time::sleep(Duration::from_millis(400)).await;
        rows = call(&buyer, "", Value::Null, 200).await?["capsules"].take();
        if rows[0]["bundle_cid"] == cid {
            break;
        }
    }
    // The publisher's Home repeats its offer now and then, signed again with the
    // time of that moment. Everything else in it stays as published.
    let mut offered = rows[0]["announcement"].clone();
    crate::marketplace_capsule_discovery::verify_capsule_announcement(&serde_json::from_value(
        offered.clone(),
    )?)?;
    let first_time = &published["payload"]["published_at"];
    assert!(offered["payload"]["published_at"].as_u64() >= first_time.as_u64());
    offered["payload"]["published_at"] = first_time.clone();
    assert_eq!(offered["payload"], published["payload"]);
    assert_eq!(rows[0]["trust_state"], "untrusted");
    assert_eq!(rows[0]["human_asks"], "Read all of the acme-notes service.");
    let refusal = call(&buyer, "/install", published.clone(), 409).await?;
    assert_eq!(refusal["code"], "publisher_trust_required");
    let asked = call(&buyer, "", Value::Null, 200).await?;
    assert_eq!(asked["capsules"][0]["trust_state"], "asked");
    let auth = b.join("ElastOS/System/Auth");
    let ledger = auth.join("installed-apps.json");
    assert!(!ledger.exists() && !auth.join("provider-install-grants.json").exists());
    let (did, fp) = (key.did(), key.fingerprint());
    let trust =
        format!("[[trusted_publishers]]\ndid = '{did}'\nfingerprint = '{fp}'\napproved_at = 1\n");
    fs::write(b.join("config.toml"), trust)?;
    let mismatch = "announcement_manifest_mismatch";
    let invalid = "invalid_announcement";
    let domain = "elastos.marketplace.capsule-announcement.v1";
    let signed = |mut bait: Value| -> anyhow::Result<Value> {
        let bytes = serde_json::to_vec(&bait["payload"])?;
        let sig = crate::crypto::domain_separated_sign(key.signing_key(), domain, &bytes);
        bait["signature"] = json!(sig.0);
        Ok(bait)
    };
    let mut helped = published.clone();
    helped["payload"]["bundle_cid"] = json!(with_helper);
    helped["payload"]["dependencies"] = json!([["notes-service", pin]]);
    let seal: Value = serde_json::from_slice(&fs::read(&seal)?)?;
    helped["payload"]["detached_signature"] = seal["signature"].clone();
    let refused = call(&buyer, "/install", signed(helped)?, 400).await?;
    assert_eq!(
        refused["message"],
        crate::app_install::NEEDS_HELPER,
        "{refused}"
    );
    // The publisher answers that this one is not offered any more.
    let mut ended = published.clone();
    ended["payload"]["bundle_cid"] = json!(crate::bundle_admission::tests::CID_A);
    let refused = call(&buyer, "/install", signed(ended)?, 400).await?;
    assert_eq!(refused["code"], "offer_ended");
    for (field, value, code) in [
        ("/asks", json!([]), mismatch),
        ("/detached_signature", json!("wrong"), mismatch),
        ("/name", json!("WaLLetApp"), "resident_name_reserved"),
        ("/name", json!("HOMES"), "resident_name_reserved"),
        ("/name", json!("MaRketPlace"), "resident_name_reserved"),
        ("/holder_did", json!("[::1]?#"), invalid),
        ("/bundle_cid", json!("../bundle"), invalid),
        ("/name", json!(""), invalid),
        ("/version", json!("v".repeat(65)), invalid),
        ("/description", json!("d".repeat(4097)), invalid),
        ("/published_at", json!(u64::MAX), invalid),
        ("/name", json!("x".repeat(129)), invalid),
        ("/published_at", json!(1), "offer_ended"),
    ] {
        let mut bait = published.clone();
        *bait["payload"].pointer_mut(field).unwrap() = value;
        let refused = call(&buyer, "/install", signed(bait)?, 400).await?;
        assert_eq!(refused["code"], code);
    }
    // Everything about these offers is true, and the app itself is refused: one is
    // no program, and one has nothing to open. Neither gets as far as the store.
    for (bytes, code) in [
        (b"no program".to_vec(), "capsule_request_refused"),
        (wat::parse_str("(component)")?, "app_cannot_open"),
    ] {
        let odd = drafts.join(code);
        fs::create_dir_all(&odd)?;
        fs::copy(app.join("capsule.json"), odd.join("capsule.json"))?;
        fs::write(odd.join("app.component.wasm"), bytes)?;
        let signed_odd = crate::publisher_key::sign_bundle(a, &odd, None)?;
        let odd_cid = signed_odd.cid;
        let seal = slots.join(format!("{odd_cid}.sig.json"));
        fs::copy(signed_odd.signature_file, &seal)?;
        fs::rename(&odd, slots.join(&odd_cid))?;
        fs::write(slots.join(format!("{odd_cid}.notice")), b"{}")?;
        crate::carrier::record_published_bundle(a, &odd_cid)?;
        let mut offer = published.clone();
        offer["payload"]["bundle_cid"] = json!(odd_cid);
        let seal: Value = serde_json::from_slice(&fs::read(&seal)?)?;
        offer["payload"]["detached_signature"] = seal["signature"].clone();
        let refused = call(&buyer, "/install", signed(offer)?, 400).await?;
        assert_eq!(refused["code"], code, "{refused}");
        assert!(!b.join("capsules/by-cid").exists(), "{code}: it was stored");
    }
    assert!(!b.join("capsules/by-cid").exists());
    assert!(!ledger.exists() && !auth.join("provider-install-grants.json").exists());
    let listed = |name: String| {
        serde_json::from_value::<crate::app_install::InstalledAppRecord>(json!({
            "publisher_did":did, "app_name":name, "active_cid":cid, "active_version":"0.0.1",
            "approved_asks":[], "previous_cid":null, "pending_update":null, "updated_at":1}))
    };
    // The very same files, installed as the app of somebody else.
    let mut anothers = listed("notes".into())?;
    anothers.publisher_did = crate::publisher_key::open_publisher_key(b)?.did().into();
    // Home asks again for the publisher of an installed app, and of no other.
    let ask = json!({"publisher_did": anothers.publisher_did, "app_name": "notes"});
    let waits = || -> anyhow::Result<bool> {
        let waiting = gateway_home_publisher_trust::waiting_publishers(b)?;
        Ok(waiting.contains(ask["publisher_did"].as_str().unwrap()))
    };
    let refused = call(&buyer, "/ask-publisher", ask.clone(), 400).await?;
    assert_eq!(refused["message"], "This app is not installed.");
    assert!(!waits()?);
    crate::app_install::list_app_for_test(b, anothers)?;
    call(&buyer, "/ask-publisher", ask.clone(), 200).await?;
    assert!(waits()?);
    let taken = call(&buyer, "/install", published.clone(), 400).await?;
    assert_eq!(taken["code"], "installed_from_another_publisher");
    assert!(!b.join("capsules/by-cid").exists());
    fs::remove_file(&ledger)?;
    for i in 0..128 {
        crate::app_install::list_app_for_test(b, listed(format!("app-{i}"))?)?;
    }
    let over = call(&buyer, "/install", published.clone(), 400).await?;
    assert_eq!(over["code"], "install_store_full");
    assert!(!b.join("capsules/by-cid").exists());
    fs::remove_file(&ledger)?;
    // What the list refuses is refused before anything is stored.
    let mut namesake = listed("notes".into())?;
    namesake.publisher_did = crate::publisher_key::open_publisher_key(b)?.did().into();
    namesake.active_cid = pin.clone();
    for (app, told) in [
        (listed("NOTES".into())?, crate::app_install::SAME_NAME),
        (namesake, crate::app_install::NAME_TAKEN),
    ] {
        crate::app_install::list_app_for_test(b, app)?;
        let refused = call(&buyer, "/install", published.clone(), 400).await?;
        assert_eq!(refused["message"], told);
        assert!(!b.join("capsules/by-cid").exists());
        fs::remove_file(&ledger)?;
    }
    // The list is written, and a later step of writing it fails: the app is
    // installed, and the page says so.
    let hooks = crate::auth_state_files::AUTH_STATE_WRITE_HOOKS.get_or_init(Default::default);
    let fail: crate::auth_state_files::AuthStateWriteHook =
        Box::new(|_| anyhow::bail!("the folder was not saved"));
    hooks.lock().unwrap().insert(ledger.clone(), fail);
    let row = call(&buyer, "/install", published.clone(), 200).await?;
    assert!(!hooks.lock().unwrap().contains_key(&ledger));
    assert_eq!(row["active_cid"], cid);
    assert!(b.join("capsules/by-cid").join(&cid).is_dir());
    // An installed app is no part of the release, so its list stays as it was.
    assert_eq!(fs::read(b.join("components.json"))?, components);
    // One list holds the app, the one Home launches, updates and removes from.
    assert!(!auth.join("installed-capsules.json").exists());
    let apps = crate::app_install::list_installed_apps(b)?;
    assert_eq!((apps.len(), &apps[0].active_cid), (1, &cid));
    let mine = call(&buyer, "", Value::Null, 200).await?;
    assert_eq!(mine["capsules"][0]["install_state"], "installed");
    // The page showed an earlier installation, so this one stays.
    let number = apps[0].install_number;
    let mut app =
        json!({"publisher_did":did, "app_name":apps[0].app_name, "install_number":number + 1});
    let stale = call(&buyer, "/remove", app.clone(), 400).await?;
    assert!(stale["message"]
        .as_str()
        .unwrap()
        .contains("installed again"));
    assert_eq!(crate::app_install::list_installed_apps(b)?.len(), 1);
    app["install_number"] = json!(number);
    let gone = call(&buyer, "/remove", app, 200).await?;
    assert_eq!(gone["saved_data"], "kept");
    assert!(crate::app_install::list_installed_apps(b)?.is_empty());
    let final_rows = call(&buyer, "", Value::Null, 200).await?;
    assert_eq!(final_rows["capsules"].as_array().unwrap().len(), 1);
    assert_eq!(final_rows["capsules"][0]["trust_state"], "trusted");
    // A withdrawn app is not announced again: the kept announcement is gone.
    let notice = a.join(format!("marketplace-published/{cid}.notice"));
    assert!(notice.is_file());
    crate::app_catalog::publish_catalog_revocation(a, &cid, "A fault")?;
    assert!(!notice.exists());
    // The other Home still shows it. Pressing Install there installs nothing.
    let shown = call(&buyer, "", Value::Null, 200).await?;
    assert_eq!(shown["capsules"][0]["bundle_cid"], cid);
    let refused = call(&buyer, "/install", published, 400).await?;
    assert_eq!(refused["code"], "offer_ended");
    assert!(crate::app_install::list_installed_apps(b)?.is_empty());
    tokio::join!(publisher.1.shutdown(), buyer.1.shutdown());
    Ok(())
}

#[cfg(all(test, unix))]
#[path = "gateway_method_examples_tests.rs"]
mod gateway_method_examples_tests;
