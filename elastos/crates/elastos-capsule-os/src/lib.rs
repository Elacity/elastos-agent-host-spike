//! The library for an ElastOS app: typed documents, the calls Home answers, and
//! the loop that shows an app's screen and brings it what the person did.
//!
//! An app is a type with [`App`] and one line, `export_app!(MyApp);`.
//! This crate has no runtime, server, or wasmtime dependency.

pub mod app;
pub mod host;
pub mod ui;

mod export;

#[cfg(any(test, feature = "fake"))]
pub mod fake;

pub use app::{run, App, Event, Events};
pub use host::{
    check_rooted_uri, check_utf8_text, Bus, Call, Grant, HostError, IdentityContext, News,
    RuntimeInfo, WholeRead, ANSWER_MAX, SHARED_FILE,
};
pub use ui::{
    fits_as_picture, Block, Card, Choice, Confirmation, Control, Document, Item, Span, StatusBadge,
    Tab, Table,
};
