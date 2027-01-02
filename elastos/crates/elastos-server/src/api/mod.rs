//! HTTP API module
//!
//! This module provides the HTTP API for the ElastOS runtime:
//! - Session authentication via bearer tokens
//! - Capability request/grant/deny flow
//! - Health and status endpoints

pub(crate) mod agent_plane;
pub mod auth_gateway;
pub mod auth_recovery_local;
pub mod browser_capsules;
pub mod browser_door;
pub mod browser_engine_protocol;
#[cfg(unix)]
pub mod browser_front;
mod browser_profile_reset;
#[cfg(unix)]
pub(crate) use browser_profile_reset::sealed_disk::{
    self, goes_on as disks_go_on, seal_disks_while_open,
};
pub mod browser_sessions;
pub(crate) mod capsule_inventory;
pub use capsule_inventory::capsule_source;
#[cfg(unix)]
pub mod home_key_store_gateway;
#[cfg(unix)]
pub mod home_lock_gateway;
// Runtime startup composition; this is not a capsule operation or HTTP route.
#[cfg(unix)]
pub use capsule_inventory::preparation::{
    append_admitted_model_startup_offers, complete_admitted_model_startup,
    ensure_model_preparation_inventory, settle_pending_model_startup,
};
pub mod gateway;
#[cfg(unix)]
pub(crate) use gateway::{chat_app, people_app};
pub(crate) mod gateway_local_control;
pub(crate) mod gateway_public_web_viewer;
pub(crate) mod gateway_public_web_viewer_item;
pub mod handlers;
#[cfg(unix)]
pub mod home_door;
#[cfg(unix)]
mod hosted_egress_admission;
#[cfg(unix)]
mod hosted_limits;
pub mod middleware;
mod model_provider_config;
#[cfg(unix)]
pub use model_provider_config::publish_model_offer_projection;
#[cfg(unix)]
pub(crate) use model_provider_config::seal_hosted_keys;
#[cfg(all(test, unix, feature = "passphrase-unlock"))]
pub(crate) use model_provider_config::{job_bearer_for_test, read_hosted_secret_for_test};
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod model_provider_egress;
#[cfg(unix)]
mod model_provider_egress_decision;
pub(crate) use model_provider_config::{
    ai_provider_status, any_hosted_model_shared, hosted_model_offer_hint, hosted_model_share_cards,
    load_model_provider_operator_offers, offer_is_shareable, operator_has_hosted_offer,
    save_hosted_offer, set_hosted_offer_share, HostedAiProvider, HostedModelOfferHint,
};
pub use model_provider_config::{model_provider_bridge_config, model_provider_config};
#[cfg(unix)]
#[cfg(test)]
pub(crate) use model_provider_config::{
    remove_hosted_offer, seed_model_provider_operator_offers_for_test,
};
#[cfg(all(test, unix))]
pub(crate) use model_provider_egress_decision::{approved_for_owner, plant_offer_approval};
#[cfg(unix)]
pub(crate) mod opened_archives;
mod recovery_kit_password;
pub(crate) mod recovery_note;
pub mod routes;
pub(crate) mod screen_routes;
pub mod server;
pub mod viewer_gateway;

#[cfg(test)]
mod debug_session_route;

#[cfg(test)]
pub(crate) mod method_examples;
