//! ElastOS Server
//!
//! HTTP API, CLI orchestration, and capsule loading for ElastOS.
//! This crate provides the transport layer (HTTP) and binary entry point.
//! The security-critical runtime logic lives in `elastos-runtime`.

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

pub(crate) mod action_trace;
pub(crate) mod agent_admission;
pub(crate) mod agent_record_audit;
pub(crate) mod agent_signing_key;
pub(crate) mod agents;
pub mod api;
pub mod app_catalog;
pub mod app_catalog_sync;
pub(crate) mod app_data;
pub(crate) mod app_grant_id;
pub mod app_install;
pub(crate) mod app_openers;
pub mod ask_publisher;
pub mod audit_record;
pub mod auth;
pub(crate) mod auth_state_files;
pub mod binaries;
pub mod browser_app_hosts;
pub mod build_list;
pub mod bundle_admission;
pub(crate) mod bundle_revocation;
#[cfg(test)]
mod bundle_start_tests;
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
#[cfg(test)]
mod start_census_tests;
// The Runtime's component admission check and its import table, for callers
// outside this crate: the capsule kit's host tests call them (kit item A2) so
// there is one owner and no copy to drift.
pub use component::{
    validate_component_imports, validate_component_imports_for_contract, ALLOWED_BUS_IMPORTS,
};
pub mod app_library;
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
pub mod documents;
pub mod enclave;
pub mod esp_binding;
pub mod fetcher;
pub mod gateway_cmd;
pub mod graph_storage;
pub mod home_audit;
pub(crate) mod home_key_custody;
pub(crate) mod home_view;
pub use home_key_custody::{
    probe_platform_kek, HomeKeyVault, HomePassphrase, HomeVaultPoisonedError,
    PlatformKekAvailability, SecretKey32,
};
#[cfg(unix)]
pub(crate) mod wallet_key_custody;
#[cfg(unix)]
pub use wallet_key_custody::{deliver_unlocked_home_key, lock_home_wallet, remember_wallet_bridge};
#[cfg(all(test, unix))]
pub(crate) mod home_of_2_1_fixture;
pub mod host_lock;
pub(crate) mod host_trust;
pub mod remote_seal_source;
/// A388-I1: the one host-trust entry the Runtime binary needs, at startup.
pub use host_trust::capture_at_startup as capture_host_trust_at_startup;
pub mod access_gate;
mod elacity_access_gate;
#[cfg(unix)]
pub(crate) use elacity_access_gate::managed::router as home_access_router;
use elacity_access_gate::{decimal_uint256_to_hex_quantity, provider_access_gate};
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
pub(crate) mod letter_forms;
pub mod library;
pub mod local_apps;
pub mod local_http;
pub(crate) mod model_budget;
pub mod notifications;
pub mod object_authority;
pub(crate) mod object_store;
pub mod operator_control;
pub mod own_helper;
pub mod ownership;
pub(crate) mod page_launch;
pub(crate) mod principal_did;
#[cfg(unix)]
mod program_digest;
pub mod protected_content_config;
pub(crate) mod protected_content_elacity_metadata;
pub(crate) use protected_content_elacity_metadata::rfc3339_utc;
pub(crate) mod model_runs;
mod named_addresses;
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
pub(crate) mod recovery_kit_transfer;
pub(crate) mod release_left_out;
#[cfg(unix)]
pub mod release_publication;
#[cfg(windows)]
#[path = "release_publication_windows.rs"]
pub mod release_publication;
pub mod resource_bridge;
pub mod room_service;
pub mod running_executable;
pub mod runtime;
pub mod runtime_control;
pub(crate) mod saved_permission;
#[cfg(all(test, unix, feature = "passphrase-unlock"))]
#[path = "server_infra/home_startup.rs"]
mod server_infra;
pub mod setup;
pub(crate) mod shared_files;
pub mod shares;
pub mod signature_envelope;
pub mod sources;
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
#[cfg(unix)]
mod worker_resident;

pub mod provider_claims;

#[cfg(test)]
pub mod provider_claims_tests;
#[cfg(test)]
mod wire_u15_messaging_tests;

pub mod config_file;
pub mod connection_module;
