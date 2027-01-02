//! ElastOS Server
//!
//! HTTP API, CLI orchestration, and capsule loading for ElastOS.
//! This crate provides the transport layer (HTTP) and binary entry point.
//! The security-critical runtime logic lives in `elastos-runtime`.

#[macro_use]
mod words_en;
#[macro_use]
pub mod words;

/// Where a person asks for help. Every sentence that a person cannot act on
/// alone names it, and System > About does too.
macro_rules! help_address {
    () => {
        "https://github.com/elastos/elastos-runtime/issues"
    };
}

/// What `elastos --help` says about help, and what never to send to anybody.
pub const ASK_FOR_HELP: &str = concat!(
    "Help: ask at ",
    help_address!(),
    ". Everybody can read what you write there. Say your system, the output of \
     `elastos --version` and the exact words you saw.\n\
     Nobody from ElastOS ever asks for your Recovery Kit, its password, your passphrase \
     or a Wallet key."
);

pub mod abilities;
pub mod abilities_page;
#[cfg(unix)]
mod ability_boxes;
pub(crate) mod action_trace;
pub(crate) mod agent_admission;
pub(crate) mod agent_record_audit;
pub(crate) mod agent_signing_key;
pub(crate) mod agents;
pub mod api;
pub mod app_answers;
pub mod app_catalog;
pub mod app_catalog_sync;
pub(crate) mod app_data;
mod app_files;
pub(crate) mod app_grant_id;
pub mod app_install;
pub(crate) mod app_openers;
pub mod app_pass_sale;
pub(crate) mod app_screens;
pub(crate) mod app_update_news;
pub mod ask_publisher;
pub mod audit_record;
pub mod auth;
pub(crate) mod auth_state_files;
pub mod binaries;
pub mod browser_app_hosts;
pub mod build_list;
pub mod built_webspaces;
pub mod bundle_admission;
pub(crate) mod bundle_revocation;
#[cfg(test)]
mod bundle_start_tests;
pub mod c_apps;
pub mod capability_summary;
pub(crate) mod capsule_record;
pub mod carrier;
#[cfg(test)]
mod carrier_contract_tests;
pub mod carrier_service;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod carrier_www;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod chain_web_access;
pub(crate) mod changed_part;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use carrier_www::set_policy as set_carrier_www_policy;
#[cfg(test)]
mod cc4_update_revoke_tests;
pub mod collaboration_carrier;
mod collaboration_clock;
pub mod collaboration_config;
pub(crate) mod collaboration_contact_store;
pub(crate) mod collaboration_core;
/// Device signing authority is deliberately unavailable outside this crate.
///
/// ```compile_fail
/// use elastos_server::collaboration_device_authority::DefaultConversationDeviceAuthority;
/// ```
pub(crate) mod collaboration_custody_messages;
pub mod collaboration_default_conversation;
pub(crate) mod collaboration_delivery;
pub(crate) mod collaboration_device_authority;
pub(crate) mod collaboration_direct_messages;
pub(crate) mod collaboration_discovery;
pub(crate) mod collaboration_discovery_runtime;
pub(crate) mod collaboration_history;
pub mod collaboration_network;
pub mod collaboration_presence;
pub(crate) mod collaboration_presence_grant;
pub mod collaboration_product;
pub(crate) mod collaboration_profile_authority;
pub(crate) mod collaboration_profile_loader;
mod collaboration_profile_updates;
pub mod collaboration_protocol;
pub(crate) mod collaboration_rate_limit;
pub mod collaboration_release_network;
pub mod collaboration_startup;
pub(crate) mod collaboration_transport;
pub(crate) mod component;
#[cfg(test)]
mod confine_helper_tests;
#[cfg(test)]
mod loader_census_tests;
pub mod managed;
#[cfg(test)]
mod managed_tests;
pub mod marketplace_capsule_discovery;
pub mod marketplace_capsule_publish;
pub mod provider_install;
mod release_closure;
pub(crate) mod right_uses;
#[cfg(test)]
mod start_census_tests;
// The Runtime's component admission check and its import table, for callers
// outside this crate: the capsule kit's host tests call them (kit item A2) so
// there is one owner and no copy to drift.
pub use component::{
    validate_component_imports, validate_component_imports_for_manifest, ALLOWED_BUS_IMPORTS,
};
pub mod app_library;
pub(crate) mod app_right_words;
pub(crate) mod computer_sleep;
pub mod content;
pub mod crypto;
pub mod custody_cmd;
pub(crate) mod custody_consent;
pub(crate) mod custody_consent_protocol;
pub(crate) mod custody_node_card;
pub(crate) mod custody_owner_requests;
pub(crate) mod custody_pool_descriptor;
pub use custody_pool_descriptor::finish_in_progress_rollover as finish_in_progress_custody_rollover;
pub(crate) mod custody_pool_notices;
pub(crate) mod custody_pool_resolver;
pub mod custody_pool_seal;
pub(crate) mod custody_pool_service;
pub mod custody_pool_setup;
pub(crate) mod custody_release_limits;
pub(crate) mod custody_surface;
pub mod dev_host;
pub mod dev_loader;
pub mod did_route_resolver;
pub(crate) mod disk_reserve;
mod document_types;
pub mod documents;
pub mod enclave;
pub mod esp_binding;
pub mod fetcher;
pub(crate) mod file_launch;
pub(crate) mod file_viewer;
#[cfg(unix)]
pub mod first_update;
pub(crate) mod game_launch;
pub mod gateway_cmd;
pub mod graph_storage;
pub mod home_audit;
pub(crate) mod home_key_custody;
#[cfg(unix)]
pub(crate) mod home_opens_itself;
#[cfg(unix)]
pub(crate) mod home_secrets;
pub(crate) mod home_view;
pub use home_key_custody::{HomeKeyVault, HomePassphrase, HomeVaultPoisonedError, SecretKey32};
#[cfg(unix)]
pub(crate) mod home_key_slot;
#[cfg(unix)]
pub use home_key_slot::forget as forget_key_store;
#[cfg(unix)]
pub(crate) mod home_key_store;
#[cfg(unix)]
pub use home_secrets::ask_in_this_terminal;
#[cfg(unix)]
pub(crate) mod wallet_key_custody;
#[cfg(unix)]
pub use wallet_key_custody::{deliver_unlocked_home_key, lock_home_wallet, remember_wallet_bridge};
#[cfg(all(test, unix))]
pub(crate) mod home_of_2_1_fixture;
pub mod host_lock;
pub(crate) mod host_trust;
pub mod household;
pub mod remote_seal_source;
/// A388-I1: the one host-trust entry the Runtime binary needs, at startup.
pub use host_trust::capture_at_startup as capture_host_trust_at_startup;
pub mod access_gate;
mod elacity_access_gate;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use elacity_access_gate::answer_as_witness;
#[cfg(unix)]
pub(crate) use elacity_access_gate::managed::router as home_access_router;
#[cfg(all(test, unix))]
pub(crate) use elacity_access_gate::tests::world as paid_world;
use elacity_access_gate::{decimal_uint256_to_hex_quantity, provider_access_gate};
pub(crate) mod identity_renewal;
pub mod init;
pub mod inspect_provider;
mod install_transaction;
#[cfg(all(debug_assertions, unix))]
pub use install_transaction::HeldInstallationLock;
pub(crate) mod installed_release;
pub mod ipfs;
pub(crate) mod ipfs_exchange;
#[cfg(test)]
#[path = "../../elastos-runtime/src/isolated_test_subscriber.rs"]
mod isolated_test_subscriber;
pub(crate) mod jev_approval_lens;
#[cfg(unix)]
pub mod key_keeper;
pub mod lasting;
#[cfg(not(unix))]
pub(crate) mod letter_forms;
#[cfg(unix)]
pub(crate) use elastos_household::letter_forms;
pub mod library;
pub mod local_apps;
pub mod local_http;
pub(crate) mod model_budget;
pub mod notifications;
pub mod object_authority;
pub(crate) mod object_store;
mod old_app_files;
pub mod operator_control;
pub mod outside_services;
pub mod own_helper;
pub mod owned_copies;
pub mod ownership;
pub(crate) mod page_launch;
pub mod paid_apps;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod paid_witness;
#[cfg(unix)]
pub mod person_move;
#[cfg(unix)]
pub mod photo_reader;
pub(crate) mod principal_did;
#[cfg(unix)]
mod program_digest;
pub mod protected_content_config;
pub(crate) mod protected_content_elacity_metadata;
pub(crate) use protected_content_elacity_metadata::rfc3339_utc;
pub(crate) mod model_runs;
mod named_addresses;
pub(crate) mod plan_answer;
pub(crate) mod protected_content_market;
pub mod protected_content_play_receipt;
pub(crate) mod protected_content_pool_open;
pub mod protected_content_runtime;
pub mod provider_resource;
pub(crate) mod public_ipfs_store;
pub(crate) mod public_metadata_car;
pub(crate) mod public_metadata_consent;
pub(crate) mod public_metadata_publisher;
pub mod publisher_key;
#[cfg(unix)]
pub mod recovery_kit_transfer;
#[cfg(windows)]
#[path = "recovery_kit_transfer_windows.rs"]
pub mod recovery_kit_transfer;
pub(crate) mod release_left_out;
pub(crate) mod release_program;
#[cfg(unix)]
pub mod release_publication;
#[cfg(windows)]
#[path = "release_publication_windows.rs"]
pub mod release_publication;
pub mod resource_bridge;
#[cfg(target_os = "linux")]
pub mod rest;
pub mod room_service;
pub mod running_executable;
pub mod runtime;
pub mod runtime_control;
pub(crate) mod saved_permission;
pub mod sealed;
#[cfg(all(test, unix, feature = "passphrase-unlock"))]
#[path = "server_infra/home_startup.rs"]
mod server_infra;
pub mod service_kit;
pub mod setup;
pub(crate) mod shared_files;
pub mod shares;
pub mod signature_envelope;
mod signed_form;
pub mod sources;
pub mod speed;
pub mod stage_cmd;
pub mod stop_request;
#[cfg(unix)]
pub mod supervisor;
#[cfg(windows)]
#[path = "supervisor_windows.rs"]
pub mod supervisor;
mod supervisor_protocol;
#[cfg(test)]
mod test_clock;
#[cfg(all(test, unix))]
mod test_support;
pub mod third_party_install;
pub mod tls_provider;
pub mod update;
pub mod update_controller;
#[cfg(unix)]
pub mod vm_provider;
#[cfg(unix)]
pub mod worker_load_home;
#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod worker_load_installed_tests;
/// A system without a box has no worker. Tests that ask for one compile there,
/// and one that is run there says why it cannot.
#[cfg(all(
    test,
    unix,
    not(all(
        not(elastos_unsupported_os_check),
        any(target_os = "macos", target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))
))]
mod worker_load_installed_tests {
    pub(crate) async fn provider_with_worker() -> (
        std::sync::Arc<elastos_compute::providers::ComponentProvider>,
        tempfile::TempDir,
    ) {
        panic!("this system has no box for an app's own process")
    }

    pub(crate) fn install_worker_program(_: &std::path::Path) {
        panic!("this system has no box for an app's own process")
    }

    pub(crate) fn worker_binary() -> &'static [u8] {
        panic!("this system has no box for an app's own process")
    }
}
#[cfg(unix)]
mod worker_resident;

pub mod provider_claims;

#[cfg(test)]
pub mod provider_claims_tests;
#[cfg(test)]
mod wire_u15_messaging_tests;

pub mod config_file;
mod connection_addresses;
pub mod connection_lines;
pub mod connection_module;
mod connection_pass;
pub(crate) mod connection_places;
pub(crate) mod known_identity_keys;
