//! Runtime bootstrap and initialization
//!
//! Handles the complete startup sequence:
//! 1. Initialize primitives (time, audit, metrics)
//! 2. Initialize capability system
//! 3. Initialize capsule manager
//! 4. Initialize messaging
//! 5. Initialize content resolver
//! 6. Initialize request handler
//! 7. Launch shell capsule
//!
//! Also handles graceful shutdown.

mod runtime_builder;
mod shell;

#[cfg(test)]
pub use runtime_builder::{BuildError, ElastosRuntime, StartError, StopError};
pub use runtime_builder::{ConfigFile, RuntimeConfig, TrustedPublisher};
pub use shell::ShellConfig;
#[cfg(test)]
pub use shell::{ShellError, ShellManager};
