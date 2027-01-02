//! Marketplace as a sealed app: apps, models and protected items. It has no
//! address and no key. Everything it shows comes from Home's service
//! `catalog`, and everything it does is a request that Home carries out.

// There is nothing here for a computer itself but the tests.
#![cfg(any(test, target_arch = "wasm32"))]

mod app;
mod copies;
mod market;
mod media;
mod pass;
mod store;
mod view;
mod watch;
mod words;

#[cfg(test)]
mod tests;

#[cfg(target_arch = "wasm32")]
elastos_capsule_os::export_screen_app!(app::Program);
