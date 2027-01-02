//! Chat: Community, the room of a Home, and messages to your contacts.
//!
//! This app holds no key and keeps no message. Home has them, sends them and
//! tries again while the other Home is away, also when Chat is closed. The app
//! asks Home for what it shows, and Home makes every change, for the person
//! who opened the app.
//!
//! The program itself is for Home alone, so a build for this computer has only
//! the tests.
#![cfg(any(test, target_arch = "wasm32"))]

mod chat;
mod facts;
mod list;
mod run;
mod text;
mod view;
mod words;

use base64::Engine as _;

fn base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

#[cfg(target_arch = "wasm32")]
elastos_capsule_os::export_screen_app!(run::Program);

#[cfg(test)]
mod tests;
