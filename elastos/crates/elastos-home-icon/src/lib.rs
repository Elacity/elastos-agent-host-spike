//! Home as a program with an icon.
//!
//! It gets Home, starts it with the computer and without a terminal window,
//! shows in the menu bar or tray whether it runs, opens its page, stops it and
//! removes it completely. It has no right of its own over anything in Home: it
//! runs the same commands that a person can type, and Home still starts
//! locked. Whoever likes the command goes on using it, also beside this icon.
#![cfg(unix)]

pub mod engine;
pub mod get;
pub mod install;
pub mod menu;
pub mod page;
pub mod place;
pub mod process;
pub mod release;
pub mod remove;
pub mod system;
pub mod words;

#[cfg(target_os = "macos")]
pub mod mac;

pub mod dbus;
pub mod linux;
