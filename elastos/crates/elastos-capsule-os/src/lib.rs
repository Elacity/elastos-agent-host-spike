//! Guest-side typed documents and the host calls a capsule may make.
//! This crate has no runtime, server, or wasmtime dependency.

pub mod host;
pub mod ui;

#[cfg(any(test, feature = "fake"))]
pub mod fake;

pub use host::{
    check_rooted_uri, check_utf8_text, Bus, Grant, HostError, IdentityContext, RuntimeInfo,
};
pub use ui::{
    Block, Card, Choice, Confirmation, Control, Document, Item, Span, StatusBadge, Tab, Table,
};
