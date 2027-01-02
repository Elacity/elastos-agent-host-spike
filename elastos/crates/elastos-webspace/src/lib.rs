//! What a WebSpace that people build is made of: the description it carries,
//! and the questions Home asks its program.
//!
//! Home and the program in WebAssembly use the same crate. It reads no file, no
//! clock and no address. A WebSpace is a type with [`WebSpace`] and one line,
//! `export_webspace!(Club);`.
//!
//! First version, for review. Home uses it only when its owner has turned on
//! WebSpaces that people build.

mod about;
mod carry;
mod program;
mod words;

pub use about::{
    About, Column, ColumnKind, Kind, Place, Row, KEPT_NAMES, MAX_ABOUT_BYTES, MAX_ROW_BYTES, SCHEMA,
};
pub use carry::{about_in, with_section, SECTION};
pub use program::{answer, usual_name, Answer, Ask, Count, May, Thing, WebSpace, Who};
pub use words::{check_item, check_words, clean_words};
