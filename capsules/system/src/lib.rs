//! System: how a person's Home is set up. See README.md for what is done here
//! and what Home does itself.

pub mod app;
pub mod data;
pub mod page;
pub mod program;
pub mod view;

// The names of these exports are none that a linker for a computer itself takes.
#[cfg(target_arch = "wasm32")]
elastos_capsule_os::export_screen_app!(program::Program);

#[cfg(test)]
mod tests;
