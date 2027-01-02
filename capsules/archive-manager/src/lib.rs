//! Archive: shows what is inside an archive, and has Home copy files out.
//!
//! The person opens an archive in Library. Home tells this app its address and
//! answers questions about that one file: what is in it, the beginning of a
//! file in it, and to copy files into a folder of the person. The app never
//! gets the archive itself. Home copies only after the person confirmed it,
//! once for each confirmation.

pub mod app;
pub mod archive;
pub mod chooser;
pub mod program;
pub mod tree;
pub mod words;

#[cfg(target_arch = "wasm32")]
elastos_capsule_os::export_screen_app!(crate::program::Archive);
