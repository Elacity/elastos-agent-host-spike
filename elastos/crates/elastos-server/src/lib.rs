//! ElastOS Server
//!
//! HTTP API, CLI orchestration, and capsule loading for ElastOS.
//! This crate provides the transport layer (HTTP) and binary entry point.
//! The security-critical runtime logic lives in `elastos-runtime`.

pub(crate) mod agent_admission;
pub(crate) mod agent_record_audit;
pub(crate) mod agents;
pub mod api;
pub mod auth;
pub(crate) mod auth_state_files;
pub mod binaries;
pub mod browser_app_hosts;
pub mod bundle_admission;
#[cfg(test)]
mod bundle_start_tests;
pub(crate) mod capsule_record;
pub mod carrier;
#[cfg(test)]
mod carrier_contract_tests;
pub mod carrier_service;
pub mod collaboration_carrier;
pub mod collaboration_config;
pub(crate) mod collaboration_contact_store;
pub(crate) mod collaboration_core;
pub mod collaboration_default_conversation;
/// Device signing authority is deliberately unavailable outside this crate.
///
/// ```compile_fail
/// use elastos_server::collaboration_device_authority::DefaultConversationDeviceAuthority;
/// ```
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
pub mod documents;
pub mod esp_binding;
pub mod fetcher;
pub mod gateway_cmd;
pub mod host_lock;
pub mod init;
pub mod inspect_provider;
mod install_transaction;
pub(crate) mod installed_release;
pub mod ipfs;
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
pub mod protected_content_runtime;
pub mod provider_resource;
pub mod publisher_key;
#[cfg(unix)]
pub mod release_publication;
#[cfg(windows)]
#[path = "release_publication_windows.rs"]
pub mod release_publication;
pub mod resource_bridge;
pub mod room_service;
pub mod runtime;
pub mod runtime_control;
pub mod setup;
pub mod shares;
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
