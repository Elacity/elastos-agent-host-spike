//! Home authority inventory. The scan covers production sources under
//! elastos-server/src/api/ only. Its call census does not see callers outside
//! api/, aliased or function-pointer calls, macro-generated calls, or calls to
//! gates defined outside gateway_home_token.rs. The counted gate table covers every production
//! `require_*` function in gateway_home_token.rs. A call is counted when its
//! actor is Home, can resolve to Home, or has an unresolved local actor list.
//! Calls within the verifier module are forwarding, so route entries start in
//! other compiled API files. A new gate or unresolved call requires a row.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::start_census_tests as source;

#[derive(Clone, Debug)]
struct AuthorityRow {
    file: &'static str,
    function: &'static str,
    gate: &'static str,
    count: usize,
    authority: &'static str,
}

// Every production require_* definition in gateway_home_token.rs has one
// decision here. This is deliberately a counted table: a new definition must
// be reviewed before the call-site scan can pass.
fn gate_decisions() -> BTreeMap<&'static str, (bool, &'static str)> {
    BTreeMap::from([
        ("require_home_launch_token_context", (true, "")),
        // The same for one app, also from Home's own page, which draws its screen.
        ("require_drawn_app_launch_context", (true, "")),
        ("require_home_page_or_cli_launch_context", (true, "")),
        ("require_app_change_grant", (true, "")),
        ("require_key_command_grant", (true, "")),
        (
            "require_home_page_launch_request",
            (false, "Page provenance only"),
        ),
        ("require_home_launch_grant", (true, "")),
        ("require_home_launch_token_for_any_context", (true, "")),
        ("require_home_launch_token_for_any_app_context", (true, "")),
        ("require_home_projection_launch_token_context", (true, "")),
        ("require_home_viewer_launch_token_context", (true, "")),
        (
            "require_internal_shell_content_open_context",
            (false, "home-shell actor only"),
        ),
        ("require_internal_shell_launch_grant_principal", (true, "")),
        ("require_internal_shell_agent_launch_grant", (true, "")),
        ("require_internal_shell_projection_context", (true, "")),
        ("require_internal_shell_resident_principal", (true, "")),
        ("require_launch_bound_token", (true, "")),
        ("require_home_token", (true, "")),
        ("require_home_token_context", (true, "")),
        // Frame routes admit the signed-in Home token from the header or the cookie.
        ("require_frame_launch", (true, "")),
        (
            "require_signed_browser_launch",
            (false, "Browser-only actor list"),
        ),
        ("require_gateway_launch_for", (true, "")),
        ("require_gateway_launch", (true, "")),
        ("require_runtime_wallet_authority", (true, "")),
        // Upstream 2.0.2: an app capsule's own launch token, for the apps the
        // caller names (agents refused), like require_runtime_wallet_authority.
        ("require_app_runtime_wallet_authority", (true, "")),
        (
            "require_internal_shell_runtime_wallet_authority",
            (true, ""),
        ),
        ("require_home_runtime_wallet_authority", (true, "")),
        ("require_home_launch_token_binding", (true, "")),
        ("require_home_launch_token_for_any_from", (true, "")),
        (
            "require_home_launch_token_for_any_from_with_origin",
            (true, ""),
        ),
        (
            "require_home_launch_token_for_any_from_expected_did",
            (true, ""),
        ),
        ("require_carried_home_launch_token", (true, "")),
        (
            "require_home_launch_token_value_from_expected_did",
            (true, ""),
        ),
        (
            "require_launch_token_schema",
            (false, "Payload schema check only"),
        ),
        (
            "require_capsule_browser_origin",
            (false, "Opaque origin check only"),
        ),
        (
            "require_grant_proof_binding_owner",
            (false, "Mint-side grant binding ownership check"),
        ),
        (
            "require_resident_owner",
            (false, "Human Home owner principal check only"),
        ),
        (
            "require_exact_home_browser_origin",
            (false, "Same-origin check only"),
        ),
        (
            "require_internal_shell_origin",
            (false, "Browser provenance check only"),
        ),
    ])
}

// A wrapper is counted when a direct or already-counted wrapper call admits
// Home. Guarded connector wrappers remain listed
// as non-admitting decisions, so a new wrapper needs an explicit decision.
fn wrapper_decisions() -> BTreeMap<&'static str, (bool, &'static str)> {
    BTreeMap::from([
        ("require_auth_home_or_system_context", (true, "")),
        ("require_capsule_catalog_token", (true, "")),
        ("require_home_active_shell_wallet_authority", (true, "")),
        ("require_home_active_shell_token_context", (true, "")),
        ("require_home_active_shell_update_token_context", (true, "")),
        ("require_home_shell_state_token_context", (true, "")),
        ("require_home_wallet_connector_authority", (true, "")),
        ("require_paired_wallet_authority", (true, "")),
        ("require_passkey_add_launch", (true, "")),
        ("require_full_recovery_import_launch", (true, "")),
        ("require_library_object_viewer_context", (true, "")),
        ("require_opened_file", (true, "")),
        ("require_viewer_library_launch_context", (true, "")),
        ("require_viewer_bound_launch_token_context", (true, "")),
        (
            "require_wallet_connector_launch_authority",
            (false, "Connector ID guard"),
        ),
        (
            "require_wallet_connector_launch_context",
            (false, "Connector ID guard"),
        ),
    ])
}

fn counted_gate_total() -> usize {
    gate_decisions()
        .values()
        .filter(|(admit, _)| *admit)
        .count()
        + wrapper_decisions()
            .values()
            .filter(|(admit, _)| *admit)
            .count()
}

fn source_gate_names(code: &str) -> BTreeSet<String> {
    code.lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let after = line
                .strip_prefix("fn ")
                .or_else(|| line.find(" fn ").map(|at| &line[at + 4..]))?;
            let name = after.split_once('(')?.0;
            name.starts_with("require_").then(|| name.to_string())
        })
        .collect()
}

// These HeaderMap gates have fixed non-Home actors and do not enter the Home
// call census. A new API HeaderMap gate needs a decision in one of the tables.
fn other_api_header_gate_decisions() -> BTreeMap<&'static str, &'static str> {
    BTreeMap::from([
        ("require_wallet_link_context", "WalletConnect actor only"),
        ("require_wallet_app_launch_authority", "Wallet actor only"),
        ("require_system_admin", "System actor and admin passkey"),
        // Upstream 2.0.2 gates with fixed non-Home actors.
        (
            "require_system_passkey_admin",
            "System actor and admin passkey (require_system_admin)",
        ),
        (
            "require_hosted_setup",
            "System actor and admin passkey (require_system_passkey_admin), after the question whether this computer can keep an online model apart",
        ),
        ("require_custody_admin", "Custody actor and admin passkey"),
        (
            "require_attempt",
            "WalletConnect sign-in attempt headers, no launch token",
        ),
    ])
}

#[test]
fn every_api_header_gate_has_a_decision() {
    let decided: BTreeSet<_> = gate_decisions()
        .keys()
        .chain(wrapper_decisions().keys())
        .chain(other_api_header_gate_decisions().keys())
        .map(|name| (*name).to_string())
        .collect();
    let mut unreviewed = BTreeSet::new();
    for (file, raw) in source::production_sources() {
        if !file.starts_with("elastos-server/src/api/") || file.contains("/gateway_tests/") {
            continue;
        }
        let code = source::code_only(&raw);
        for name in source_gate_names(&code) {
            let open = code
                .find(&format!("fn {name}("))
                .expect("gate definition has a parameter list")
                + "fn ".len()
                + name.len();
            let signature = &code[open..call_end(&code, open)];
            if signature.contains("HeaderMap") && !decided.contains(&name) {
                unreviewed.insert(format!("{file}::{name}"));
            }
        }
    }
    assert!(
        unreviewed.is_empty(),
        "API HeaderMap gates need a decision: {unreviewed:?}"
    );
}

#[test]
fn every_home_token_gate_has_a_counted_decision() {
    let sources = source::production_sources();
    let raw = &sources["elastos-server/src/api/gateway_home_token.rs"];
    let definitions = source_gate_names(&source::code_only(raw));
    let decisions = gate_decisions();
    assert_eq!(
        definitions,
        decisions.keys().map(|name| (*name).to_string()).collect(),
        "gateway_home_token.rs gate definitions changed"
    );
    assert!(decisions.values().filter(|(admit, _)| *admit).count() > 0);
    assert!(decisions
        .values()
        .all(|(admit, reason)| *admit || !reason.is_empty()));
}

fn rows() -> Vec<AuthorityRow> {
    const AUTH: &str = "elastos-server/src/api/auth_gateway.rs";
    const ROOTS: &str = "elastos-server/src/api/auth_gateway/root_readiness.rs";
    const CATALOG: &str = "elastos-server/src/api/gateway_capsule_catalog.rs";
    const EXTERNAL: &str = "elastos-server/src/api/gateway_home_external_link.rs";
    const INBOX_SERVICE: &str = "elastos-server/src/api/gateway_inbox_service.rs";
    const HOME_RUNTIME: &str = "elastos-server/src/api/gateway_home_runtime.rs";
    const FRONTDOOR: &str = "elastos-server/src/api/gateway_frontdoor.rs";
    const SUPERVISOR: &str = "elastos-server/src/api/handlers/supervisor_api.rs";
    const SHARED: &str = "elastos-server/src/api/gateway_home_shared_content.rs";
    const SHARE_FILE: &str = "elastos-server/src/api/gateway_share_person.rs";
    const HOME_SYSTEM: &str = "elastos-server/src/api/gateway_home_system.rs";
    const APP_QUESTION: &str = "elastos-server/src/api/gateway_app_question.rs";
    const STEP_UP: &str = "elastos-server/src/api/gateway_passkey_step_up.rs";
    const CLI_MINT: &str = "elastos-server/src/api/gateway_home_cli_mint.rs";
    const ROOM: &str = "elastos-server/src/api/gateway_room.rs";
    const SEARCH: &str = "elastos-server/src/api/gateway_search.rs";
    const ROUTES: &str = "elastos-server/src/api/routes.rs";
    const VIEWER: &str = "elastos-server/src/api/viewer_gateway.rs";
    const SITE: &str = "elastos-server/src/api/gateway_site.rs";
    const CONNECTORS: &str = "elastos-server/src/api/gateway_wallet_connectors.rs";
    const HOME_CONNECTOR: &str = "elastos-server/src/api/gateway_home_wallet_connector.rs";
    const WALLET_ACCOUNTS: &str = "elastos-server/src/api/gateway_wallet_accounts.rs";
    const WALLET_SERVICE: &str = "elastos-server/src/api/gateway_wallet_service/questions.rs";
    const WALLET_SIGNIN: &str = "elastos-server/src/api/gateway_wallet_signin.rs";
    const WALLETCONNECT: &str = "elastos-server/src/api/gateway_walletconnect.rs";
    const WEB_ACCESS: &str = "elastos-server/src/api/gateway_web_access.rs";
    const MOVE: &str = "elastos-server/src/api/gateway_person_move.rs";
    let row = |file, function, gate, count, authority| AuthorityRow {
        file,
        function,
        gate,
        count,
        authority,
    };
    vec![
        row(
            "elastos-server/src/api/home_lock_gateway.rs",
            "owner_session",
            "require_home_page_or_cli_launch_context",
            1,
            "runtime-admin:active human admin with a Home session",
        ),
        row(
            "elastos-server/src/api/gateway_home_key_command.rs",
            "approved",
            "require_key_command_grant",
            1,
            "runtime-admin:human Home owner approved exactly this command about Home's keys with a passkey",
        ),
        row(
            "elastos-server/src/api/gateway_home_publisher_trust.rs",
            "approve_request",
            "require_home_launch_grant",
            1,
            "runtime-admin:home_admin_context+require_hosted_step_up_launch+fresh intent-bound passkey",
        ),
        row(
            "elastos-server/src/api/home_key_store_gateway.rs",
            "confirmed_on_home_page",
            "require_home_launch_token_binding",
            1,
            "runtime-admin:owner_session+require_hosted_step_up_launch+fresh passkey for one operation",
        ),
        row(
            AUTH,
            "require_passkey_add_launch",
            "require_home_token_context",
            1,
            "runtime-admin:require_hosted_step_up_launch+is_admin",
        ),
        row(
            AUTH,
            "sign_out_session_inner",
            "require_home_token_context",
            1,
            "home-own",
        ),
        row(
            AUTH,
            "browser_session",
            "require_home_token_context",
            1,
            "home-own:names the session that a new sign-in in this browser ends",
        ),
        row(
            AUTH,
            "full_recovery_bundle_export_inner",
            "require_home_launch_token_binding",
            1,
            "runtime-admin:require_active_passkey_principal_for_context+runtime_wallet_authority",
        ),
        row(
            AUTH,
            "recovery_kit_saved_inner",
            "require_home_launch_token_binding",
            1,
            "home-own:their own kit, by the id of a file this Home gave them; it only ends a reminder",
        ),
        row(
            "elastos-server/src/api/auth_recovery_local.rs",
            "remove_local_recovery_archives",
            "require_home_launch_token_binding",
            1,
            "home-own:their own saved kits, after a passkey approval for this very file",
        ),
        row(
            AUTH,
            "require_full_recovery_import_launch",
            "require_home_launch_token_binding",
            1,
            "home-own:the signed-in person's own launch, before their kit is read",
        ),
        row(
            AUTH,
            "full_recovery_bundle_import_upload",
            "require_full_recovery_import_launch",
            1,
            "home-own:who may send a kit is looked at before its bytes are taken",
        ),
        row(
            AUTH,
            "full_recovery_bundle_import_inner",
            "require_full_recovery_import_launch",
            1,
            "runtime-admin:require_active_passkey_principal_for_context+runtime_wallet_authority; conditional did via recovery_kit_import_inner -> verify_did_recovery_import_proof",
        ),
        row(
            AUTH,
            "full_recovery_bundle_import_approved",
            "require_carried_home_launch_token",
            1,
            "home-own:names the session this recovery just made, to bind it to the restored Profile; conditional did via recovery_kit_import_inner -> verify_did_recovery_import_proof",
        ),
        row(
            AUTH,
            "moving_person",
            "require_auth_home_or_system_context",
            1,
            "home-own:require_active_passkey_principal_for_context; every step of a move is the caller's own, and a Home without the switch answers none",
        ),
        row(
            AUTH,
            "open_moved_account",
            "require_full_recovery_import_launch",
            1,
            "home-own:moving_person; the caller's own move, after their passkey for it, and whoever comes stays a guest; no did proof is taken",
        ),
        row(
            MOVE,
            "approved",
            "require_home_launch_token_binding",
            1,
            "home-own:fresh intent-bound passkey for the caller's own move, after moving_person",
        ),
        row(
            MOVE,
            "end_other_windows",
            "require_home_launch_token_binding",
            1,
            "home-own:names the caller's session, which is the one that stays",
        ),
        row(
            MOVE,
            "wallet_authority",
            "require_home_launch_token_binding",
            1,
            "home-own:runtime_wallet_authority of the caller",
        ),
        row(
            AUTH,
            "refresh_session_inner",
            "require_home_token_context",
            1,
            "home-own",
        ),
        row(
            AUTH,
            "require_auth_home_or_system_context",
            "require_home_launch_token_for_any_context",
            1,
            "runtime-admin:active principal or passkey checks at callers",
        ),
        row(
            AUTH,
            "replacement_wallet_authority",
            "require_runtime_wallet_authority",
            1,
            "delegates:wallet via replacement shell token and verified actor binding",
        ),
        row(
            AUTH,
            "account_in_use",
            "require_runtime_wallet_authority",
            1,
            "delegates:wallet ListAccounts for the person who imports a Recovery Kit",
        ),
        row(
            CATALOG,
            "capsule_interface_invoke",
            "require_home_launch_token_for_any_app_context",
            2,
            "home-own",
        ),
        row(
            CATALOG,
            "dispatch_capsule_affordance",
            "require_home_launch_token_for_any_app_context",
            1,
            "home-own",
        ),
        row(
            CATALOG,
            "require_capsule_catalog_token",
            "require_home_launch_token_for_any_context",
            1,
            "home-own",
        ),
        row(
            EXTERNAL,
            "home_external_link",
            "require_home_token_context",
            1,
            "home-own",
        ),
        row(
            EXTERNAL,
            "home_external_link_app",
            "require_home_token_context",
            1,
            "home-own",
        ),
        row(
            HOME_RUNTIME,
            "launch_home_app",
            "require_home_page_or_cli_launch_context",
            1,
            "home-own:Home page or home-cli grant; conditional model+peer via Inbox services sync, conditional object via home_view",
        ),
        row(
            FRONTDOOR,
            "gateway_admission",
            "require_home_active_shell_wallet_authority",
            1,
            "delegates:wallet via /api/apps/home/* front door",
        ),
        row(
            SHARED,
            "home_shared_content_check",
            "require_home_token_context",
            1,
            "delegates:ipfs via content_pinned_here -> local_cid_pinned -> registry.send_raw",
        ),
        row(
            SHARED,
            "home_shared_content_get",
            "require_home_token_context",
            1,
            "delegates:ipfs+content via content_pinned_here -> local_cid_pinned -> registry.send_raw and invoke_provider",
        ),
        row(
            SHARE_FILE,
            "home_share_file_look",
            "require_home_token_context",
            1,
            "home-own:the person's own file and contacts",
        ),
        row(
            SHARE_FILE,
            "home_share_file_send",
            "require_home_token_context",
            1,
            "delegates:content+peer via person_share::share and send_text_authorized",
        ),
        row(
            SHARE_FILE,
            "home_share_file_stop",
            "require_home_token_context",
            1,
            "delegates:content+ipfs via person_share::stop and stop_sharing_one_with_contacts",
        ),
        row(
            SHARE_FILE,
            "home_share_file_list",
            "require_home_token_context",
            1,
            "home-own:the person's own shares and contacts",
        ),
        row(
            HOME_SYSTEM,
            "home_events",
            "require_home_runtime_wallet_authority",
            1,
            "delegates:wallet+object via home_realtime_snapshot -> home_desktop_events_signature -> registry.send_raw(object/events)",
        ),
        row(
            HOME_SYSTEM,
            "home_events_stream",
            "require_home_runtime_wallet_authority",
            1,
            "delegates:wallet+object via home_realtime_snapshot -> home_desktop_events_signature -> registry.send_raw(object/events)",
        ),
        row(
            HOME_SYSTEM,
            "requested_home_summary",
            "require_home_active_shell_wallet_authority",
            1,
            "delegates:wallet+object via home_desktop_objects_summary -> registry.send_raw(object/list) -> home_trash_desktop_object -> registry.send_raw(object/roots)",
        ),
        row(
            HOME_SYSTEM,
            "require_home_active_shell_wallet_authority",
            "require_home_runtime_wallet_authority",
            1,
            "delegates:wallet via Home token",
        ),
        row(
            HOME_SYSTEM,
            "require_home_active_shell_wallet_authority",
            "require_runtime_wallet_authority",
            1,
            "delegates:wallet via local Home and shell actor list",
        ),
        row(
            HOME_SYSTEM,
            "home_background_image",
            "require_home_token_context",
            1,
            "home-own",
        ),
        row(
            HOME_SYSTEM,
            "home_v2_frame",
            "require_frame_launch",
            1,
            "home-own: /api/apps/home/frame admits the signed-in caller's Home token, including a Guest, and returns that principal's frame; the one check runs before the read and again before a frame is returned or after a wait; /api/residents/frame admits one attach shell on the managed Runtime",
        ),
        row(
            HOME_SYSTEM,
            "home_v2_frame_shown",
            "require_frame_launch",
            1,
            "home-own: /api/apps/home/frame/shown admits the signed-in caller's Home token, including a Guest, and records only when that opening's first frame painted in Home's local speed table",
        ),
        row(
            HOME_SYSTEM,
            "home_v2_press",
            "require_frame_launch",
            1,
            "home-own: /api/apps/home/press admits the signed-in caller's Home token, including a Guest, before reading the body; /api/residents/press uses the bound attach-shell principal on the managed Runtime",
        ),
        row(
            HOME_SYSTEM,
            "forward_frame_input",
            "require_frame_launch",
            1,
            "home-own: Home sends the verified principal's frame input through its managed Runtime attach shell",
        ),
        row(
            "elastos-server/src/api/gateway_home_desk.rs",
            "person",
            "require_frame_launch",
            1,
            "home-own: /api/apps/home/desk admits the signed-in caller's Home token, including a Guest, before a turn is read, and again before a scene is returned; /api/residents/desk uses the bound attach-shell principal on the managed Runtime",
        ),
        row(
            APP_QUESTION,
            "looker",
            "require_frame_launch",
            1,
            "home-own: /api/apps/home/frame/question, /api/apps/home/frame/answer and /api/apps/home/frame/picture admit the signed-in caller's Home token, as the app's frame does; the question is one that Inbox shows this person, the answer passes the checks of an answer in Inbox, and the picture is one of this person's own",
        ),
        row(
            HOME_SYSTEM,
            "home_runtime_ensure",
            "require_home_token",
            1,
            "home-own",
        ),
        // The same signed-in person again: whose bar orders the prepared apps.
        row(
            HOME_SYSTEM,
            "home_runtime_ensure",
            "require_home_token_context",
            1,
            "home-own",
        ),
        row(
            HOME_SYSTEM,
            "require_home_active_shell_token_context",
            "require_home_token_context",
            1,
            "home-own",
        ),
        row(
            HOME_SYSTEM,
            "require_home_active_shell_update_token_context",
            "require_home_launch_token_for_any_context",
            1,
            "home-own",
        ),
        row(
            HOME_SYSTEM,
            "require_home_shell_state_token_context",
            "require_home_launch_token_for_any_context",
            1,
            "home-own",
        ),
        row(
            "elastos-server/src/api/gateway_library_service.rs",
            "home_film",
            "require_home_page_or_cli_launch_context",
            1,
            "delegates:object via gateway_provider_proxy(object/stat) and gateway_library_download, as Library's page of the same person; Home's page gets the bytes of a film or a sound and of no other file",
        ),
        row(
            "elastos-server/src/api/gateway_home_tab.rs",
            "from_home",
            "require_home_token_context",
            1,
            "home-own:Home's page asks how a tab of the same person and sign-in goes, ends it, makes a new link for the same item and answers what the tab asked; it never gets the launch of the app",
        ),
        row(
            "elastos-server/src/api/gateway_home_tab.rs",
            "home_tab_copy",
            "require_home_token_context",
            1,
            "delegates:object via viewer_opened_file_content, as the tab of Viewer that this person has open and that waits for exactly this answer; the bytes of the version that the tab shows, and of no other file",
        ),
        row(
            "elastos-server/src/api/gateway_screen.rs",
            "screen_of",
            "require_drawn_app_launch_context",
            1,
            "home-own:the launch of exactly the app in the path, before the body is read and again before an answer goes out; verify_screen_launch then refuses Home, its shells and agents",
        ),
        row(
            "elastos-server/src/api/gateway_screen.rs",
            "window_closed",
            "require_home_token_context",
            1,
            "home-own:Home's page says that the person closed a window; verify_screen_window then takes only a launch of that app from the same person and the same sign-in, and only that launch's own System window counts as closed",
        ),
        row(
            "elastos-server/src/api/gateway_screen.rs",
            "screen_news",
            "require_home_token_context",
            2,
            "home-own:Home's page asks which of its windows have news, before and after the wait; verify_screen_launch then takes for each only a launch of that app from the same person and the same sign-in, and the answer names places in the list and nothing of an app",
        ),
        row(
            "elastos-server/src/api/gateway_screen.rs",
            "home_picture",
            "require_drawn_app_launch_context",
            1,
            "home-own:a picture of one of Home's services for the person of that same launch; the Runtime said before that the app's screen shows this very name",
        ),
        row(
            "elastos-server/src/api/gateway_screen.rs",
            "with_files_of_chat",
            "require_drawn_app_launch_context",
            1,
            "home-own:for a run of the release's Chat of that same sign-in, Home names beside a notice that a press made the app that shows the file; the service library looks at it as that person",
        ),
        row(
            STEP_UP,
            "launch_of_question",
            "require_carried_home_launch_token",
            1,
            "home-own:only chooses for which page a step-up is; the launch must be of an app this sign-in has open and Home must have put this exact question to this person; passkey_step_up_begin_inner runs its own checks on the chosen launch",
        ),
        row(
            "elastos-server/src/api/gateway_photos.rs",
            "person",
            "require_home_launch_token_for_any_context",
            1,
            "app-own:Library's page, for the photos of the person who is signed in",
        ),
        row(
            STEP_UP,
            "passkey_step_up_begin_inner",
            "require_home_token_context",
            1,
            "runtime-admin:require_hosted_step_up_launch+passkey_for_launch",
        ),
        row(
            STEP_UP,
            "passkey_step_up_cancel_inner",
            "require_home_token_context",
            1,
            "runtime-admin:claim_pending",
        ),
        row(
            STEP_UP,
            "passkey_step_up_complete_inner",
            "require_home_token_context",
            1,
            "runtime-admin:claim_pending+complete_authentication",
        ),
        row(
            CLI_MINT,
            "home_admin_context",
            "require_home_token_context",
            1,
            "runtime-admin:human admin passkey before cli mint begin, approve, cancel, or waiting",
        ),
        row(
            CLI_MINT,
            "owner",
            "require_app_change_grant",
            1,
            "runtime-admin:human Home owner approved exactly this app install or removal with a passkey",
        ),
        row(
            ROUTES,
            "principal_from_capsule_name",
            "require_internal_shell_launch_grant_principal",
            1,
            "app-grant:walked manifest name binds grant; admits Home only when the walked name is home",
        ),
        row(
            ROUTES,
            "agent_launch_grant",
            "require_internal_shell_agent_launch_grant",
            1,
            "app-grant:owner's internal-shell grant names one Agent and the walked host actor, lasts at most 60 seconds, and is consumed once by Runtime",
        ),
        row(
            ROUTES,
            "kept_launch_reader",
            "require_internal_shell_projection_context",
            1,
            "app-grant:launch-bound page token; Home actor only when the kept page resolves to home",
        ),
        row(
            ROUTES,
            "resident_launch",
            "require_internal_shell_resident_principal",
            1,
            "runtime-admin:human Home owner only on POST /api/launch/resident; 60-second home-shell launch grant bound to elastos://bundle/<cid>",
        ),
        row(
            VIEWER,
            "require_viewer_library_launch_context",
            "require_home_viewer_launch_token_context",
            1,
            "app-own: actor equals URL viewer; Home refused by is_viewer_capsule",
        ),
        row(
            VIEWER,
            "require_viewer_bound_launch_token_context",
            "require_home_projection_launch_token_context",
            1,
            "app-own: actor equals URL viewer; Home refused by is_viewer_capsule",
        ),
        row(
            SUPERVISOR,
            "supervisor_launch_principal_from_input",
            "require_internal_shell_launch_grant_principal",
            1,
            "app-grant:installed manifest name binds grant; admits Home only when the walked name is home",
        ),
        row(
            VIEWER,
            "home_launch_content",
            "require_home_page_or_cli_launch_context",
            1,
            "home-own:Home page or home-cli grant; content page gets its own launch-bound token",
        ),
        row(
            FRONTDOOR,
            "gateway_admission",
            "require_gateway_launch_for",
            1,
            "home-own:front door admission before route checks",
        ),
        row(
            FRONTDOOR,
            "home_resident_owner_context",
            "require_home_page_or_cli_launch_context",
            1,
            "runtime-admin:human Home owner only on POST /api/apps/home/launch/resident; Home-page provenance via home_admin_context or exported owner CLI grant via require_resident_owner",
        ),
        row(
            EXTERNAL,
            "home_external_link_app",
            "require_carried_home_launch_token",
            1,
            "app-grant:list not resolved: counted; checked against Home launch targets",
        ),
        row(
            HOME_RUNTIME,
            "launch_home_app",
            "require_carried_home_launch_token",
            1,
            "app-grant:list not resolved: counted; target grant verified; conditional model+peer via Inbox services sync, conditional object via home_view",
        ),
        row(
            INBOX_SERVICE,
            "launch",
            "require_carried_home_launch_token",
            1,
            "home-own:Home makes this launch of Inbox itself, for a minute and for the person whose app asks, and reads it back at once with the checks of Inbox's page; no answer has it",
        ),
        row(
            HOME_SYSTEM,
            "home_active_shell_get",
            "require_home_active_shell_token_context",
            1,
            "home-own",
        ),
        row(
            HOME_SYSTEM,
            "home_active_shell_update",
            "require_home_active_shell_update_token_context",
            1,
            "home-own",
        ),
        row(
            HOME_SYSTEM,
            "home_appearance_preferences_update",
            "require_home_active_shell_token_context",
            1,
            "home-own",
        ),
        row(
            SEARCH,
            "home_search",
            "require_home_shell_state_token_context",
            1,
            "home-own:Home page or shell grant; object looks in the files of the signed-in caller only",
        ),
        row(
            HOME_SYSTEM,
            "home_browser_state_get",
            "require_home_shell_state_token_context",
            1,
            "home-own",
        ),
        row(
            HOME_SYSTEM,
            "home_browser_state_update",
            "require_home_shell_state_token_context",
            1,
            "home-own",
        ),
        row(
            HOME_SYSTEM,
            "require_home_active_shell_token_context",
            "require_home_active_shell_update_token_context",
            1,
            "home-own",
        ),
        row(
            HOME_CONNECTOR,
            "require_paired_wallet_authority",
            "require_home_runtime_wallet_authority",
            1,
            "delegates:wallet via Home connector authority",
        ),
        row(
            HOME_CONNECTOR,
            "require_paired_wallet_authority",
            "require_carried_home_launch_token",
            1,
            "delegates:wallet via connector launch binding; list not resolved: counted",
        ),
        row(
            ROOM,
            "gateway_carrier_bootstrap",
            "require_gateway_launch",
            1,
            "delegates:peer via managed_runtime_carrier_bootstrap or gateway_provider_carrier_bootstrap -> registry.send_raw(peer/get_ticket)",
        ),
        row(
            SITE,
            "cid_route_admitted",
            "require_gateway_launch",
            1,
            "delegates:content via CID serving",
        ),
        row(
            CONNECTORS,
            "require_wallet_connector_launch_authority",
            "require_runtime_wallet_authority",
            1,
            "delegates:wallet via connector actor validation; list not resolved: counted",
        ),
        row(
            CONNECTORS,
            "require_wallet_connector_launch_context",
            "require_home_launch_token_context",
            1,
            "app-grant:list not resolved: counted; connector actor validation",
        ),
        row(
            VIEWER,
            "viewer_launch_read",
            "require_launch_bound_token",
            1,
            "app-grant:launch-bound page token; require_launch_bound_token checks the viewer actor and bound launch id",
        ),
        row(AUTH, "passkey_add_begin_inner", "require_passkey_add_launch", 1,
            "runtime-admin:require_hosted_step_up_launch+active admin passkey"),
        row(AUTH, "passkey_add_complete_inner", "require_passkey_add_launch", 1,
            "runtime-admin:require_hosted_step_up_launch+active admin passkey"),
        row(AUTH, "passkey_demote_guest_inner", "require_auth_home_or_system_context", 1,
            "runtime-admin:active principal+is_admin"),
        row(AUTH, "passkey_list_inner", "require_auth_home_or_system_context", 1,
            "runtime-admin:active principal+self or admin filter"),
        row(AUTH, "passkey_promote_admin_inner", "require_auth_home_or_system_context", 1,
            "runtime-admin:active principal+is_admin"),
        // Upstream 2.0.2 moved the revoke body into the scoped function; the
        // old name is now a test-only wrapper.
        row(AUTH, "passkey_revoke_scoped_inner", "require_auth_home_or_system_context", 1,
            "runtime-admin:revoke_passkey_for_actor_approved"),
        row(AUTH, "passkey_revoke_scoped_inner", "require_home_launch_token_binding", 1,
            "runtime-admin:account removal consumes a passkey step-up bound to this launch"),
        row(AUTH, "wallet_session_approval", "require_home_launch_token_binding", 1,
            "runtime-admin:a wallet sign-in session consumes a passkey step-up for the operation; account administration needs is_admin"),
        row(WALLET_ACCOUNTS, "wallet_inventory", "require_home_launch_token_binding", 1,
            "delegates:wallet via runtime_wallet_authority ListAccounts; the launch's own session lists its sign-in methods"),
        row(WALLET_SIGNIN, "actor", "require_home_launch_token_binding", 1,
            "home-own:the launch's own live session grant for this person's wallet sign-in methods"),
        row(WEB_ACCESS, "allow", "require_home_launch_token_binding", 1,
            "runtime-admin:is_owner needs a human and ensure_admin_context, before and inside the save; allow_hosts_if consumes a passkey step-up for exactly these hosts; chain names the addresses it would ask, no request leaves"),
        row(WEB_ACCESS, "read", "require_home_launch_token_binding", 1,
            "app-own:Wallet or Marketplace reads which addresses its own requests still need, never the owner's list; chain names the addresses it would ask, no request leaves"),
        row(WALLETCONNECT, "internet", "require_runtime_wallet_authority", 1,
            "runtime-admin:WalletConnect internet consent; a new request needs ensure_admin_context"),
        row(AUTH, "recovery_kit_import_inner_with_creator_recovery_wraps", "require_auth_home_or_system_context", 1,
            "runtime-admin:active passkey principal+request binding; conditional did via verify_did_recovery_import_proof"),
        row(ROOTS, "recovery_status_inner", "require_auth_home_or_system_context", 1,
            "runtime-admin:active passkey principal"),
        row(AUTH, "revoke_session", "require_auth_home_or_system_context", 1,
            "runtime-admin:active principal+self or admin"),
        row(CATALOG, "capsule_catalog", "require_capsule_catalog_token", 2,
            "home-own:catalog read"),
        row(CATALOG, "capsule_catalog", "require_home_launch_token_for_any_context", 1,
            "home-own:Marketplace alone is told about the default pool"),
        row(CATALOG, "capsule_interfaces", "require_capsule_catalog_token", 1,
            "home-own:interface read"),
        row(HOME_CONNECTOR, "home_tx_review", "require_paired_wallet_authority", 1, "delegates:wallet review"),
        row(WALLET_SERVICE, "home_wallet_question", "require_home_token_context", 1,
            "home-own:Home's page reads the question that Home put to this person; the number names it and the person and sign-in must be its own"),
        row(WALLET_SERVICE, "home_wallet_answer", "require_home_token_context", 1,
            "delegates:wallet+chain via the Wallet page's own functions, once, for the question that stood in front of this person"),
        row(HOME_CONNECTOR, "require_home_wallet_connector_authority", "require_paired_wallet_authority", 1, "delegates:wallet connector"),
        row(HOME_CONNECTOR, "home_wallet_connector_evm_link_challenge", "require_home_wallet_connector_authority", 1,
            "delegates:wallet via connector authority"),
        row(HOME_CONNECTOR, "home_wallet_connector_evm_link_verify", "require_home_wallet_connector_authority", 1,
            "delegates:wallet via connector authority; conditional chain via erc1271_is_valid_signature"),
        row(HOME_CONNECTOR, "home_wallet_connector_bitcoin_link_challenge", "require_home_wallet_connector_authority", 1,
            "delegates:wallet via connector authority"),
        row(HOME_CONNECTOR, "home_wallet_connector_bitcoin_link_verify", "require_home_wallet_connector_authority", 1,
            "delegates:wallet via connector authority"),
        row(HOME_CONNECTOR, "home_wallet_connector_approval_handoff", "require_home_wallet_connector_authority", 1,
            "delegates:wallet via connector authority"),
        row(HOME_CONNECTOR, "home_wallet_connector_approval_complete", "require_home_wallet_connector_authority", 1,
            "delegates:wallet via connector authority"),
        row(VIEWER, "require_library_object_viewer_context", "require_viewer_library_launch_context", 1,
            "app-own: actor equals URL viewer; Home refused by is_viewer_capsule"),
        row(VIEWER, "require_viewer_bound_launch_token_context", "require_viewer_library_launch_context", 1,
            "app-own: actor equals URL viewer; Home refused by is_viewer_capsule"),
        row(VIEWER, "viewer_content", "require_viewer_bound_launch_token_context", 1,
            "app-own: actor equals URL viewer; Home refused by is_viewer_capsule"),
        row(VIEWER, "viewer_library_summary", "require_viewer_library_launch_context", 1,
            "app-own: actor equals URL viewer; Home refused by is_viewer_capsule"),
        row(VIEWER, "viewer_storage_target", "require_viewer_bound_launch_token_context", 1,
            "app-own: actor equals URL viewer; Home refused by is_viewer_capsule"),
        row(VIEWER, "require_opened_file", "require_home_viewer_launch_token_context", 1,
            "app-own: actor equals URL viewer, which must be Viewer; the grant names the one file; Home refused by is_viewer_capsule"),
        row(VIEWER, "viewer_opened_file", "require_opened_file", 1,
            "app-own: Viewer's grant for one file; name, size, kind and time of that file"),
        row(VIEWER, "viewer_opened_file_content", "require_opened_file", 1,
            "app-own: Viewer's grant for one file; the bytes of that file"),
        row(VIEWER, "opened_file_is_there", "require_opened_file", 1,
            "app-own: Viewer's grant for one file; whether that file is there and the same"),
        row(VIEWER, "viewer_library_object_get", "require_library_object_viewer_context", 1,
            "app-own: actor equals URL viewer; Home refused by is_viewer_capsule; object via viewer_object_provider_request"),
        row(
            "elastos-server/src/api/gateway_provider_proxy.rs",
            "third_party_provider_proxy",
            "require_home_launch_token_binding",
            2,
            "app-grant:list not resolved: counted; active app manifest asks elastos://<scheme>/; Home refused; second call binds the token to the apps declaring this operation",
        ),
    ]
}

// This is a bounded source check, not a proof that a conditional branch runs.
// Keep the names in the needles assembled at run time, so this test's own text
// cannot supply a production call to the source scan.
struct ProviderFunction {
    file: String,
    name: String,
    code: String,
    raw: String,
}

fn provider_functions() -> (Vec<ProviderFunction>, BTreeMap<String, Vec<usize>>) {
    let mut functions = Vec::new();
    let mut by_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (file, raw) in source::production_sources() {
        if !file.starts_with("elastos-server/src/") {
            continue;
        }
        let code = source::code_only(&raw);
        for (at, _) in code.match_indices(&["f", "n "].concat()) {
            if at > 0
                && (code.as_bytes()[at - 1].is_ascii_alphanumeric()
                    || code.as_bytes()[at - 1] == b'_')
            {
                continue;
            }
            let start = at + 3;
            let end = start
                + code[start..]
                    .bytes()
                    .take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
                    .count();
            if end == start || !matches!(code.as_bytes().get(end), Some(b'(' | b'<')) {
                continue;
            }
            let Some(open) = code[end..].find(['{', ';']).map(|offset| end + offset) else {
                continue;
            };
            if code.as_bytes()[open] != b'{' {
                continue;
            }
            let mut depth = 0;
            let mut close = None;
            for (offset, byte) in code.as_bytes()[open..].iter().enumerate() {
                match byte {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(open + offset + 1);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let Some(close) = close else { continue };
            let name = code[start..end].to_string();
            let index = functions.len();
            functions.push(ProviderFunction {
                file: file.clone(),
                name: name.clone(),
                code: code[open..close].to_string(),
                raw: raw[open..close].to_string(),
            });
            by_name.entry(name).or_default().push(index);
        }
    }
    (functions, by_name)
}

#[test]
fn viewer_route_rows_pin_capsule_check_before_token() {
    let (functions, _) = provider_functions();
    let viewer_file = ["elastos-server/src/api/", "viewer_gateway.rs"].concat();
    let check = ["is_", "viewer_capsule"].concat();
    let sites = [
        (
            ["viewer_", "library_summary"].concat(),
            ["require_viewer_", "library_launch_context"].concat(),
        ),
        (
            ["viewer_", "content"].concat(),
            ["require_viewer_", "bound_launch_token_context"].concat(),
        ),
        (
            ["viewer_", "storage_target"].concat(),
            ["require_viewer_", "bound_launch_token_context"].concat(),
        ),
        (
            ["require_library_", "object_viewer_context"].concat(),
            ["require_viewer_", "library_launch_context"].concat(),
        ),
        (
            ["require_", "opened_file"].concat(),
            ["require_home_", "viewer_launch_token_context"].concat(),
        ),
    ];
    for (name, token) in sites {
        let function = functions
            .iter()
            .find(|function| function.file == viewer_file && function.name == name)
            .unwrap_or_else(|| panic!("missing viewer gate {name}"));
        let check_at = function
            .code
            .find(&format!("{check}("))
            .unwrap_or_else(|| panic!("{name} lost {check}"));
        let token_at = function
            .code
            .find(&format!("{token}("))
            .unwrap_or_else(|| panic!("{name} lost {token}"));
        assert!(
            check_at < token_at,
            "{name} checks token before viewer capsule"
        );
    }
}

fn provider_literal(argument: &str) -> Option<String> {
    let literal = argument.trim().strip_prefix('"')?;
    let value = literal.split_once('"')?.0;
    (!value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'))
    .then(|| value.to_string())
}

fn provider_calls(function: &ProviderFunction) -> (Vec<String>, BTreeSet<String>) {
    let mut schemes = Vec::new();
    let mut callees = BTreeSet::new();
    let bytes = function.code.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if !(bytes[at].is_ascii_alphabetic() || bytes[at] == b'_') {
            at += 1;
            continue;
        }
        let start = at;
        at += 1;
        while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_') {
            at += 1;
        }
        let name = &function.code[start..at];
        let open = at
            + bytes[at..]
                .iter()
                .take_while(|byte| byte.is_ascii_whitespace())
                .count();
        if bytes.get(open) != Some(&b'(') {
            continue;
        }
        let send = ["send", "_raw"].concat();
        let data = ["provider", "_data"].concat();
        let invoke = ["invoke", "_provider"].concat();
        if name == send || name == invoke || name == data || name.ends_with(&format!("_{data}")) {
            let end = call_end(&function.code, open);
            let raw_call = &function.raw[start..end];
            let args = call_arguments(raw_call);
            let scheme = if name == send {
                args.first().and_then(|arg| provider_literal(arg))
            } else if name == invoke {
                let code_call = &function.code[start..end];
                code_call
                    .find("target:")
                    .and_then(|offset| provider_literal(&raw_call[offset + "target:".len()..]))
            } else {
                args.get(1).and_then(|arg| provider_literal(arg))
            };
            if let Some(scheme) = scheme {
                schemes.push(scheme);
            }
        }
        callees.insert(name.to_string());
    }
    (schemes, callees)
}

fn walk_provider_reach(
    functions: &[ProviderFunction],
    by_name: &BTreeMap<String, Vec<usize>>,
    index: usize,
    depth: usize,
    path: &mut Vec<usize>,
    found: &mut BTreeMap<String, String>,
) {
    if path.contains(&index) {
        return;
    }
    path.push(index);
    let function = &functions[index];
    let (schemes, callees) = provider_calls(function);
    for scheme in schemes {
        let chain = path
            .iter()
            .map(|at| functions[*at].name.as_str())
            .collect::<Vec<_>>()
            .join(" -> ");
        found
            .entry(scheme)
            .or_insert_with(|| format!("{chain} ({})", function.file));
    }
    if depth < 4 {
        for name in callees {
            let Some(candidates) = by_name.get(&name) else {
                continue;
            };
            let local: Vec<_> = candidates
                .iter()
                .copied()
                .filter(|at| functions[*at].file == function.file)
                .collect();
            let next = if local.len() == 1 {
                Some(local[0])
            } else if local.is_empty() && candidates.len() == 1 {
                Some(candidates[0])
            } else {
                None
            };
            if let Some(next) = next {
                walk_provider_reach(functions, by_name, next, depth + 1, path, found);
            }
        }
    }
    path.pop();
}

fn provider_reach_exceptions(
) -> BTreeMap<(&'static str, &'static str, &'static str), (&'static str, &'static str)> {
    // Each entry is (row key, scheme, "not reached because ..."). None now.
    BTreeMap::new()
}

#[test]
fn every_home_authority_row_names_mechanical_provider_reach() {
    let (functions, by_name) = provider_functions();
    let exceptions = provider_reach_exceptions();
    let mut checked = 0;
    let mut used_exceptions = 0;
    let mut missing = Vec::new();
    let rows = rows();
    for row in &rows {
        let candidates = by_name
            .get(row.function)
            .expect("row function in production source");
        let index = *candidates
            .iter()
            .find(|at| functions[**at].file == row.file)
            .unwrap_or_else(|| {
                panic!("missing production function {}::{}", row.file, row.function)
            });
        let mut found = BTreeMap::new();
        walk_provider_reach(&functions, &by_name, index, 0, &mut Vec::new(), &mut found);
        for (scheme, chain) in found {
            checked += 1;
            if row
                .authority
                .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-'))
                .any(|word| word == scheme)
            {
                continue;
            }
            match exceptions.get(&(row.file, row.function, row.gate)) {
                Some((excepted, reason))
                    if *excepted == scheme && reason.starts_with("not reached because ") =>
                {
                    used_exceptions += 1;
                }
                _ => missing.push(format!(
                    "{}::{} [{}] omits {scheme}: {chain}",
                    row.file, row.function, row.gate
                )),
            }
        }
    }
    assert_eq!(
        used_exceptions,
        exceptions.len(),
        "stale provider reach exception"
    );
    println!(
        "Home provider reach: {} rows, {} schemes found mechanically, {} exceptions",
        rows.len(),
        checked,
        used_exceptions
    );
    assert!(
        missing.is_empty(),
        "authority labels omit provider schemes:\n{}",
        missing.join("\n")
    );
}

fn call_end(text: &str, open: usize) -> usize {
    let mut depth = 0;
    for (at, byte) in text.bytes().enumerate().skip(open) {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return at + 1;
                }
            }
            _ => {}
        }
    }
    panic!("unclosed call at {open}");
}

fn call_arguments(call: &str) -> Vec<&str> {
    let body = &call[call.find('(').unwrap() + 1..call.len() - 1];
    let mut args = Vec::new();
    let mut start = 0;
    let mut depth = 0;
    for (at, byte) in body.bytes().enumerate() {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b',' if depth == 0 => {
                args.push(body[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    if !body[start..].trim().is_empty() {
        args.push(body[start..].trim());
    }
    args
}

fn actor_can_be_home(code: &str, at: usize, function: &str, gate: &str, call: &str) -> bool {
    if wrapper_decisions()
        .get(gate)
        .is_some_and(|(admit, _)| *admit)
    {
        return true;
    }
    if matches!(
        gate,
        "require_home_token"
            | "require_home_token_context"
            | "require_home_runtime_wallet_authority"
            | "require_gateway_launch"
            | "require_gateway_launch_for"
    ) {
        return true;
    }
    let args = call_arguments(call);
    let actor = if gate == "require_launch_bound_token" {
        args.get(2).copied()
    } else if gate == "require_home_projection_launch_token_context"
        || gate == "require_internal_shell_projection_context"
    {
        args.get(3).copied()
    } else {
        args.last().copied()
    }
    .unwrap_or("");
    if actor.contains("HOME_CAPSULE_ID") {
        return true;
    }
    let named_actor = actor.trim_start_matches('&').trim();
    if named_actor.starts_with('"') && named_actor.ends_with('"') {
        return named_actor == "\"home\"";
    }
    if named_actor.rsplit("::").next().is_some_and(|name| {
        !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte == b'_' || byte.is_ascii_digit())
    }) {
        return false;
    }
    // A literal list of other named actors is resolved. A variable list must
    // be traced to its local declaration. Unresolved lists stay counted.
    if actor.starts_with("&[") && actor.ends_with(']') {
        let entries = &actor[2..actor.len() - 1];
        if entries.split(',').all(|entry| {
            let entry = entry.trim();
            entry.is_empty()
                || (entry.starts_with('"') && entry.ends_with('"') && entry != "\"home\"")
                || entry.rsplit("::").next().is_some_and(|name| {
                    !name.is_empty()
                        && name.bytes().all(|byte| {
                            byte.is_ascii_uppercase() || byte == b'_' || byte.is_ascii_digit()
                        })
                })
        }) {
            return false;
        }
        return true;
    }
    let start = code[..at].rfind(&format!("fn {function}")).unwrap_or(0);
    let scope = &code[start..at];
    let var = actor.trim_start_matches('&').trim();
    if var.is_empty() || !var.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return true;
    }
    let declaration = scope
        .rfind(&format!("let {var}"))
        .or_else(|| scope.rfind(&format!("let mut {var}")));
    let Some(declaration) = declaration else {
        return true; // parameter or unresolved local list
    };
    let value = &scope[declaration..];
    if value.contains("HOME_CAPSULE_ID") {
        return true;
    }
    // A local list built from a static match is resolved when every arm
    // names only fixed capsule constants. This covers the provider proxy.
    if value.contains("match ") && value.contains("CAPSULE_ID") && !value.contains("collect::<") {
        return false;
    }
    true
}

fn found() -> BTreeMap<(String, String, String), usize> {
    let mut result = BTreeMap::new();
    let gates = gate_decisions();
    let wrappers = wrapper_decisions();
    for (file, raw) in source::production_sources() {
        if !file.starts_with("elastos-server/src/api/") || file.contains("/gateway_tests/") {
            continue;
        }
        let code = source::code_only(&raw);
        let prefix = ["require", "_"].concat();
        for (at, _) in code.match_indices(&prefix) {
            if at > 0
                && (code.as_bytes()[at - 1].is_ascii_alphanumeric()
                    || code.as_bytes()[at - 1] == b'_')
            {
                continue;
            }
            let end_name = code[at..]
                .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
                .map(|length| at + length)
                .unwrap_or(code.len());
            let open = end_name
                + code[end_name..]
                    .bytes()
                    .take_while(u8::is_ascii_whitespace)
                    .count();
            if code.as_bytes().get(open) != Some(&b'(') {
                continue;
            }
            let gate = &code[at..end_name];
            if !gates.get(gate).is_some_and(|(admit, _)| *admit)
                && !wrappers.get(gate).is_some_and(|(admit, _)| *admit)
            {
                continue;
            }
            let prefix = code[..at].rsplit('\n').next().unwrap_or("");
            if prefix.trim_end().ends_with("fn") {
                continue;
            }
            let function = source::enclosing_fn(&code, at);
            if file.ends_with("/gateway_home_token.rs") {
                continue;
            }
            let end = call_end(&code, open);
            let call = &raw[at..end];
            if !actor_can_be_home(&code, at, &function, gate, call) {
                continue;
            }
            *result
                .entry((file.clone(), function, gate.to_string()))
                .or_default() += 1;
        }
    }
    result
}

#[test]
fn every_home_admitting_route_has_an_authority_row() {
    let found = found();
    let decisions = wrapper_decisions();
    let discovered: BTreeSet<_> = found
        .keys()
        .filter(|(_, function, _)| function.starts_with("require_"))
        .map(|(_, function, _)| function.as_str())
        .collect();
    assert_eq!(
        discovered,
        decisions.keys().copied().collect(),
        "API wrapper decisions changed"
    );
    assert!(decisions
        .values()
        .all(|(admit, reason)| *admit || !reason.is_empty()));
    let mut listed = BTreeSet::new();
    let mut classes = BTreeMap::new();
    let mut open = Vec::new();
    let mut calls = 0;
    for row in rows() {
        let key = (
            row.file.to_string(),
            row.function.to_string(),
            row.gate.to_string(),
        );
        assert!(
            listed.insert(key.clone()),
            "duplicate authority row: {key:?}"
        );
        assert_eq!(
            found.get(&key).copied().unwrap_or(0),
            row.count,
            "stale authority row: {key:?}"
        );
        let class = row.authority.split(':').next().unwrap();
        assert!(matches!(
            class,
            "home-own" | "runtime-admin" | "delegates" | "app-grant" | "app-own"
        ));
        *classes.entry(class).or_insert(0usize) += 1;
        calls += row.count;
        if row.authority.contains("OPEN") {
            open.push(format!("{}::{} [{}]", row.file, row.function, row.gate));
        }
    }
    let missing: Vec<_> = found
        .iter()
        .filter(|(key, _)| !listed.contains(*key))
        .collect();
    assert!(
        missing.is_empty(),
        "unlisted Home authority routes: {missing:#?}"
    );
    println!(
        "Home authority (production elastos-server/src/api/ only; call census misses outside-api callers, aliased/function-pointer calls, macro-generated calls, and calls to gates outside gateway_home_token.rs): {} gates, {} rows, {} calls; {:?}; OPEN rows: {:?}",
        counted_gate_total(),
        listed.len(),
        calls,
        classes,
        open
    );
}

/// Every question whether a header is there at all: `contains_key(name)`, and
/// `get(name)` that is only looked at for something or nothing.
fn presence_questions(raw: &str) -> Vec<String> {
    let lines = raw
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"));
    let text: String = lines.flat_map(str::split_whitespace).collect();
    let mut asked = Vec::new();
    for call in ["contains_key(", ".get("] {
        for (at, _) in text.match_indices(call) {
            let rest = &text[at + call.len()..];
            let Some((name, after)) = rest.split_once(')') else {
                continue;
            };
            if call == ".get("
                && !after.starts_with(".is_none()")
                && !after.starts_with(".is_some()")
            {
                continue;
            }
            let name = name.rsplit("::").next().unwrap_or(name);
            let name = name.trim_matches(['"', '&', '*', ',']);
            asked.push(name.to_ascii_lowercase().replace('_', "-"));
        }
    }
    asked
}

/// `from_terminal` alone decides whether a program asks or a page. A door that
/// looks for one of its headers itself can decide otherwise than the check
/// behind it. The front door reads the value of an Origin that is there: once
/// to compare it with this Home, and once to refuse one that nobody can read.
#[test]
fn one_question_decides_whether_a_terminal_asks() {
    assert_eq!(
        presence_questions(
            "if !headers.contains_key(\n    axum::http::header::ORIGIN,\n) || \
             headers.get(\"Sec-Fetch-Site\").is_none() || headers.get(\"referer\") == own {"
        ),
        ["origin", "sec-fetch-site"]
    );
    let mut asks = BTreeMap::new();
    for (file, raw) in source::production_sources() {
        for name in presence_questions(&raw) {
            if matches!(&*name, "origin" | "referer" | "sec-fetch-site") {
                *asks.entry((file.clone(), name)).or_insert(0) += 1;
            }
        }
    }
    let front_door = "elastos-server/src/api/gateway_frontdoor.rs";
    let known = (front_door.to_string(), "origin".to_string());
    assert_eq!(asks, BTreeMap::from([(known, 2)]), "ask from_terminal");
}

#[test]
fn existing_documents_home_token_refusal_remains_present() {
    let name = [
        "test_library_home_token_",
        "cannot_mutate_documents_provider",
    ]
    .concat();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api/gateway_tests/documents.rs");
    let text = fs::read_to_string(path).unwrap();
    assert!(text.contains(&["async fn ", name.as_str(), "("].concat()));
}

#[test]
fn viewer_launch_read_starts_with_its_bound_gate_and_existing_rows_remain() {
    let sources = source::production_sources();
    let raw = &sources["elastos-server/src/api/viewer_gateway.rs"];
    let code = source::code_only(raw);
    let function = ["viewer", "_launch", "_read"].concat();
    let start = code
        .find(&format!("async fn {function}("))
        .expect("launch read function in production source");
    let end = code[start..]
        .find("async fn kept_launch_from_runtime(")
        .map(|offset| start + offset)
        .expect("next production function");
    let body = &code[start..end];
    let first = gate_decisions()
        .keys()
        .chain(wrapper_decisions().keys())
        .filter_map(|gate| body.find(&format!("{gate}(")).map(|at| (at, *gate)))
        .min_by_key(|(at, _)| *at)
        .expect("launch read authority call");
    let gate = ["require", "_launch", "_bound_token"].concat();
    assert_eq!(first.1, gate, "first launch read authority call");
    let runtime_read = [
        "kept_launch",
        "_from_runtime",
        "(data_dir, &id, Some(&token), kind, rest)",
    ]
    .concat();
    assert!(
        body.contains(&runtime_read),
        "launch read uses the bound id"
    );
    let row = rows()
        .into_iter()
        .find(|row| row.function == function)
        .expect("launch read inventory row");
    assert_eq!(row.gate, gate);
    assert!(row
        .authority
        .starts_with("app-grant:launch-bound page token"));
    assert!(row.authority.contains(&gate));
    let verifier = source::code_only(&sources["elastos-server/src/api/gateway_home_token.rs"]);
    let gate_start = verifier
        .find(&format!("fn {gate}("))
        .expect("launch-bound gate definition");
    let gate_end = verifier[gate_start..]
        .find("pub(crate) fn require_home_token(")
        .map(|offset| gate_start + offset)
        .expect("next token gate definition");
    let gate_body = &verifier[gate_start..gate_end];
    assert!(gate_body.contains("LaunchBound::Required"));
    let home_gate = ["require", "_home", "_token_context"].concat();
    assert!(
        !gate_body.contains(&format!("{home_gate}(")),
        "launch-bound gate also accepts a Home session"
    );
    let open_rows: Vec<_> = rows()
        .into_iter()
        .filter(|row| row.authority.contains("OPEN"))
        .map(|row| row.function)
        .collect();
    assert!(open_rows.is_empty(), "Home launch/open rows are closed");

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api/gateway_tests/launch_reads.rs");
    let text = fs::read_to_string(path).unwrap();
    for name in [
        [
            "a_pages_token_reads_its_kept_launch_",
            "through_the_runtime_as_the_shell",
        ]
        .concat(),
        [
            "anything_else_is_not_found_",
            "and_the_runtime_is_not_asked",
        ]
        .concat(),
    ] {
        assert!(
            text.contains(&["async fn ", name.as_str(), "("].concat()),
            "{name}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn home_session_cannot_open_a_launch_bound_viewer_page() {
    let dir = tempfile::tempdir().unwrap();
    let token = issue_home_launch_token(dir.path(), HOME_CAPSULE_ID).unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-elastos-home-token", token.parse().unwrap());
    headers.insert(HOST, "localhost:61180".parse().unwrap());
    headers.insert("origin", "null".parse().unwrap());
    let Err(error) = require_launch_bound_token(dir.path(), &headers, "image-viewer", false) else {
        panic!("Home session passed the viewer launch gate");
    };
    assert!(
        error.to_string().contains("not bound to a content launch"),
        "{error}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn home_session_cannot_pass_an_app_only_gate() {
    let dir = tempfile::tempdir().unwrap();
    let token = issue_home_launch_token(dir.path(), HOME_CAPSULE_ID).unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-elastos-home-token", token.parse().unwrap());
    headers.insert(HOST, "localhost:61180".parse().unwrap());
    headers.insert("origin", "http://localhost:61180".parse().unwrap());
    let result = require_home_launch_token_for_any_app_context(
        dir.path(),
        &headers,
        &[DOCUMENTS_CAPSULE_ID],
    );
    let Err(error) = result else {
        panic!("Home session passed an app-only gate");
    };
    assert!(error.to_string().contains("not authorized"), "{error}");
}

#[derive(Default)]
struct CountedDocumentsProvider(AtomicUsize);

#[async_trait::async_trait]
impl Provider for CountedDocumentsProvider {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw requests only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["documents"]
    }
    fn name(&self) -> &'static str {
        "counted-documents-fixture"
    }
    async fn send_raw(&self, _request: &Value) -> Result<Value, ProviderError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"status": "ok"}))
    }
}

#[cfg(unix)]
#[tokio::test]
async fn home_session_cannot_invoke_an_app_only_documents_operation() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = test_state(dir.path());
    let registry = Arc::new(ProviderRegistry::new());
    let provider = Arc::new(CountedDocumentsProvider::default());
    crate::provider_claims::replace_builtin(&registry, "test", provider.clone())
        .await
        .expect("test provider claim");
    state.provider_registry = Some(registry);
    let app = gateway_router(state);
    let token = issue_home_launch_token(dir.path(), HOME_CAPSULE_ID).unwrap();
    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/provider/documents/create")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"title":"Denied"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        provider.0.load(Ordering::SeqCst),
        0,
        "provider received a denied call"
    );
}

pub(super) fn protected_names(repo: &Path) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for suffix in ["custody", "contracts", "runtime", "provider-contracts"] {
        // The crate name is joined at run time so the generic Runtime product
        // inventory does not count this test as a product reference.
        let crate_name = ["elastos", "protected", "content", suffix].join("-");
        let path = repo.join(format!("elastos/crates/{crate_name}/src/lib.rs"));
        let lib = fs::read_to_string(path).unwrap();
        let mut export = String::new();
        for line in lib.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("pub use ") {
                export.push_str(rest);
            } else if !export.is_empty() {
                export.push_str(trimmed);
            }
            if !export.is_empty() && export.contains(';') {
                let items = export.split_once('{').map_or_else(
                    || export.split_once("::").map(|(_, item)| item).unwrap_or(""),
                    |(_, items)| items.split_once('}').map(|(body, _)| body).unwrap_or(""),
                );
                for item in items.split(',') {
                    let name = item.trim().trim_end_matches(';').trim();
                    if protected_symbol_name(name)
                        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        names.insert(name.to_string());
                    }
                }
                export.clear();
            }
            if let Some(rest) = trimmed
                .strip_prefix("pub struct ")
                .or_else(|| trimmed.strip_prefix("pub enum "))
                .or_else(|| trimmed.strip_prefix("pub type "))
                .or_else(|| trimmed.strip_prefix("pub trait "))
                .or_else(|| trimmed.strip_prefix("pub fn "))
            {
                let name = rest
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .next()
                    .unwrap();
                if protected_symbol_name(name) {
                    names.insert(name.to_string());
                }
            }
        }
    }
    assert!(!names.is_empty(), "protected public-item scan is empty");
    for known in [
        "NodeLocalStoredShareV1",
        "DecryptSessionSecretKeyV1",
        "RuntimeReleaseCoordinator",
    ] {
        assert!(names.contains(known), "missing known public item: {known}");
    }
    names
}

pub(super) fn protected_symbol_name(name: &str) -> bool {
    [
        "Custody",
        "Decrypt",
        "decrypt",
        "Share",
        "SecretKey",
        "ContentEncryption",
        "KeyRelease",
        "RuntimeRelease",
        "SealedContribution",
        "content_key",
    ]
    .iter()
    .any(|part| name.contains(part))
}

fn walk_home_source(root: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(root).expect("Home source directory") {
        let path = entry.expect("Home source entry").path();
        let name = path.file_name().unwrap().to_string_lossy();
        if matches!(name.as_ref(), "target" | "target-build" | ".git") {
            continue;
        }
        if path.is_dir() {
            walk_home_source(&path, out);
        } else if matches!(
            path.extension().and_then(|s| s.to_str()),
            Some(
                "rs" | "js" | "mjs" | "ts" | "html" | "css" | "json" | "webmanifest" | "svg" | "md"
            )
        ) {
            out.push(path);
        }
    }
}

#[test]
fn home_sources_name_only_the_listed_protected_key_and_share_symbols() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo = manifest.ancestors().nth(3).unwrap();
    let names = protected_names(repo);
    let mut files = BTreeMap::new();
    for (file, text) in source::production_sources() {
        if file == "elastos-server/src/api/gateway.rs"
            || file == "elastos-server/src/api/gateway_creator_channel_models.rs"
            || file == "elastos-server/src/api/gateway_error_text.rs"
            || file == "elastos-server/src/api/auth_gateway.rs"
            || file.starts_with("elastos-server/src/api/auth_gateway/")
            || file == "elastos-server/src/api/viewer_gateway.rs"
            || file == "elastos-server/src/api/gateway_provider_proxy.rs"
            // Upstream 2.0.2 split the proxy into these three files.
            || file.starts_with("elastos-server/src/api/gateway_provider_proxy/")
            || file.starts_with("elastos-server/src/api/gateway_home_")
        {
            files.insert(file, text);
        }
    }
    let home_root = repo.join("capsules/home");
    let mut paths = Vec::new();
    walk_home_source(&home_root, &mut paths);
    for path in paths {
        let file = path
            .strip_prefix(repo)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        files.insert(file, fs::read_to_string(path).unwrap());
    }
    let mut hits = BTreeMap::new();
    for (file, text) in &files {
        for name in &names {
            let count = text.match_indices(name.as_str()).count();
            if count > 0 {
                hits.insert((file.clone(), name.clone()), count);
            }
        }
    }
    // OPEN rows for P2-4 follow-up. Upstream 2.0.2's creator publish (moved
    // into the proxy's creator_publish.rs) names two public types whose names
    // match the protected pattern: a pool's public identity and a royalty
    // split. Neither is key or share material.
    let open: BTreeMap<(String, String), usize> = [
        (
            "elastos-server/src/api/gateway_provider_proxy/creator_publish.rs",
            "CustodyPoolIdentityV1",
            1,
        ),
        // 2.1's listing that waits for the pool's quorum names the kind of a
        // sale's end twice; it is a public word, no key.
        (
            "elastos-server/src/api/gateway_provider_proxy/creator_publish/quorum_listing.rs",
            "RuntimeCustodyTerminalKind",
            2,
        ),
        (
            "elastos-server/src/api/gateway_provider_proxy/creator_publish_reconcile.rs",
            "RuntimeCustodyTerminalKind",
            1,
        ),
        (
            "elastos-server/src/api/gateway_provider_proxy/creator_publish_reconcile.rs",
            "RuntimeMintRoyaltyShare",
            1,
        ),
    ]
    .into_iter()
    .map(|(file, name, count)| ((file.to_string(), name.to_string()), count))
    .collect();
    assert_eq!(
        hits, open,
        "new Home key/share symbol; record an OPEN row for P2-4 follow-up"
    );
    println!("Home custody/key source rows: {} OPEN", open.len());
}
