//! ElastOS Runtime Library
//!
//! This library provides the core runtime components for ElastOS:
//! - Bootstrap: Runtime initialization and lifecycle
//! - Capability: Token-based access control
//! - Capsule: Capsule lifecycle management
//! - Handler, Messaging: the older in-process launch path, built only for tests
//! - Provider: Protocol routing and resource providers
//! - Primitives: Core types (time, audit, metrics)
//! - Session: Session management and authentication
//! - Inspect: the scope rules of a live view, built only for tests
//!
//! Content resolution and namespace mapping live in the `elastos-namespace` crate.
//! The HTTP API, CLI, and capsule loading logic live in the `elastos-server` crate.
//! This library is transport-agnostic — it has no HTTP framework dependencies.

pub mod auth;
pub mod bootstrap;
pub mod capability;
pub mod capsule;
#[cfg(test)]
pub mod handler;
#[cfg(test)]
pub mod inspect;
pub mod invoke;
#[cfg(test)]
mod isolated_test_subscriber;
#[cfg(test)]
pub mod messaging;
#[cfg(test)]
mod older_launch_path_tests;
pub mod primitives;
pub mod provider;
pub mod session;
pub mod signature;

// Re-export namespace types so existing crate consumers use the same source of truth.
pub use elastos_namespace as namespace;
pub use elastos_namespace as content;
