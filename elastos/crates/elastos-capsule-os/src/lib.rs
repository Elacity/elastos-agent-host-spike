//! The library for an ElastOS app: typed documents, the calls Home answers, and
//! the loop that shows an app's screen and brings it what the person did.
//!
//! An app is a type with [`App`] and one line, `export_app!(MyApp);`.
//! This crate has no runtime, server, or wasmtime dependency.

pub mod app;
pub mod host;
pub mod messages;
pub mod parts;
pub mod pass;
pub mod ui;
/// The larger screen, `elastos:ui@0.3`. The modules beside it are for 0.2.
pub mod v3;

mod export;
#[doc(hidden)]
pub mod seen;
mod signed;

#[cfg(any(test, feature = "fake"))]
pub mod fake;

pub use app::{run, App, Event, Events};
pub use host::{
    check_rooted_uri, check_utf8_text, Bus, Call, Grant, HostError, IdentityContext, News,
    PassProof, RuntimeInfo, WholeRead, ANSWER_MAX, SHARED_FILE,
};
pub use messages::{Delivery, Message, MessageError, MessageEvent, Person};
pub use ui::{
    fits_as_picture, Block, Card, Choice, Confirmation, Control, Document, Item, Span, StatusBadge,
    Tab, Table,
};
