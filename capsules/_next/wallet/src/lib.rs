//! Wallet, the app: addresses, balances, sending, receiving, and what others
//! ask a person to sign.
//!
//! Home keeps the keys and does every step that needs one. This program shows
//! what Home tells it and passes on what the person chose.

pub mod app;
pub mod asked;
pub mod browser;
pub mod data;
pub mod lists;
pub mod page;
#[cfg(target_arch = "wasm32")]
mod program;
pub mod qr;
pub mod screens;
pub mod text;

#[cfg(test)]
mod tests;
