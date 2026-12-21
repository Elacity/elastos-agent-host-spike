//! ElastOS Server
//!
//! HTTP API, CLI orchestration, and capsule loading for ElastOS.
//! This crate provides the transport layer (HTTP) and binary entry point.
//! The security-critical runtime logic lives in `elastos-runtime`.

pub(crate) mod action_trace;
pub(crate) mod agent_admission;
pub(crate) mod agent_record_audit;
pub(crate) mod agent_signing_key;
pub(crate) mod agents;
pub mod api;
pub mod audit_record;
pub mod auth;
pub(crate) mod auth_state_files;
pub mod binaries;
pub mod browser_app_hosts;
pub mod bundle_admission;
pub(crate) mod bundle_revocation;
#[cfg(test)]
mod bundle_start_tests;
pub(crate) mod capsule_record;
pub mod carrier;
#[cfg(test)]
mod carrier_contract_tests;
pub mod carrier_service;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod carrier_www;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use carrier_www::set_policy as set_carrier_www_policy;
pub mod collaboration_carrier;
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
extern crate self as elastos_server;
// The program runs the shared message tests too, without these items.
#[cfg(test)]
macro_rules! library_only {
    ($($item:item)*) => { $($item)* };
}
#[cfg(test)]
mod managed_tests;
pub mod provider_install;
mod release_closure;
#[cfg(test)]
mod start_census_tests;
// The Runtime's component admission check and its import table, for callers
// outside this crate: the capsule kit's host tests call them (kit item A2) so
// there is one owner and no copy to drift.
pub use component::{validate_component_imports, ALLOWED_BUS_IMPORTS};
pub mod content;
pub mod crypto;
pub(crate) mod custody_consent;
pub(crate) mod custody_consent_protocol;
pub(crate) mod custody_node_card;
pub(crate) mod custody_owner_requests;
pub(crate) mod custody_pool_descriptor;
pub(crate) mod custody_pool_notices;
pub(crate) mod custody_pool_resolver;
pub mod custody_pool_seal;
pub(crate) mod custody_pool_service;
pub mod custody_pool_setup;
pub(crate) mod custody_release_limits;
pub mod custody_seal_completion;
pub(crate) mod custody_surface;
pub mod dev_loader;
pub mod did_route_resolver;
pub mod documents;
pub mod enclave;
pub mod esp_binding;
pub mod fetcher;
pub mod gateway_cmd;
#[cfg(unix)]
pub(crate) mod home_key_custody;
#[cfg(unix)]
pub use home_key_custody::{
    probe_platform_kek, HomeKekBackend, HomeKeyVault, HomeVaultPoisonedError,
    PlatformKekAvailability,
};
pub mod host_lock;
pub(crate) mod host_trust;
pub mod remote_seal_source;
/// A388-I1: the one host-trust entry the Runtime binary needs, at startup.
pub use host_trust::capture_at_startup as capture_host_trust_at_startup;
pub mod access_gate;
mod elacity_access_gate;
#[cfg(unix)]
pub(crate) use elacity_access_gate::managed::router as home_access_router;
use elacity_access_gate::provider_access_gate;
#[cfg(all(test, unix, feature = "passphrase-unlock"))]
#[path = "server_infra/home_startup.rs"]
mod home_startup;
pub mod init;
pub mod inspect_provider;
mod install_transaction;
pub(crate) mod installed_release;
pub mod ipfs;
#[cfg(test)]
#[path = "../../elastos-runtime/src/isolated_test_subscriber.rs"]
mod isolated_test_subscriber;
pub(crate) mod jev_approval_lens;
pub mod library;
pub mod local_apps;
pub mod local_http;
pub(crate) mod model_budget;
pub mod notifications;
pub mod object_authority;
pub(crate) mod object_store;
pub mod operator_control;
pub mod ownership;
pub(crate) mod page_launch;
pub mod protected_content_config;
pub(crate) mod protected_content_elacity_metadata;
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
pub mod release_publication;
#[cfg(windows)]
#[path = "release_publication_windows.rs"]
pub mod release_publication;
pub mod resource_bridge;
pub mod room_service;
pub mod running_executable;
pub mod runtime;
pub mod runtime_control;
pub mod setup;
pub mod shares;
pub mod signature_envelope;
pub mod sources;
pub mod stage_cmd;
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
pub mod tls_provider;
pub mod update;
pub mod update_controller;
#[cfg(unix)]
pub mod vm_provider;

pub mod provider_claims;

#[cfg(test)]
pub mod provider_claims_tests;

pub mod config_file;

#[cfg(all(test, target_os = "macos"))]
#[test]
fn watch_reexec_fixture() {
    if std::env::var_os("ELASTOS_CHILD_WATCH").is_some() {
        assert!(elastos_runtime::provider::child::watch_reexec().unwrap());
    }
}

// The spend fixture is private to the library test build. Compile the same
// startup code here so the fixture exercises PreparedStartup::recheck.
#[cfg(all(test, unix))]
#[expect(
    dead_code,
    reason = "other migration entry points run in the binary suite"
)]
mod localhost_file_migration;
#[cfg(all(test, unix))]
#[path = "server_infra/managed_spend_tests.rs"]
mod server_infra;
