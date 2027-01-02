//! Provider registry for protocol routing
//!
//! Routes resource requests to appropriate providers based on URL scheme:
//! - `localhost://<file-backed-root>/...` -> Local sovereign PC2 state
//! - `elastos://...` -> Decentralized content and service namespaces
//!
//! Providers are registered at startup and can be dynamically added/removed.

#[cfg(unix)]
pub mod bridge;
#[cfg(windows)]
#[path = "bridge_windows.rs"]
pub mod bridge;
mod bridge_protocol;
#[cfg(unix)]
mod chain_resolver;
#[cfg(unix)]
mod chain_routes;
#[cfg(unix)]
mod checked_executable;
#[cfg(windows)]
#[path = "checked_executable_windows.rs"]
mod checked_executable;
#[cfg(unix)]
pub mod child;
pub mod dispatch;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod engine_graphics;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod engine_owner;
#[cfg(unix)]
pub mod engine_plan;
#[cfg(unix)]
pub mod helper_plan;
#[cfg(windows)]
#[path = "helper_plan_windows.rs"]
pub mod helper_plan;
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
mod landlock_plan;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod local_model_broker;
#[cfg(unix)]
mod macos_profile;
#[cfg(unix)]
mod model_plan;
#[cfg(unix)]
mod os_entry;
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
mod path_allow;
mod registry;
#[cfg(unix)]
mod rights;
#[cfg(unix)]
mod rights_table;
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
mod root_pin;
#[cfg(unix)]
mod seccomp_list;
#[cfg(unix)]
mod seccomp_program;

pub use bridge::{
    is_bridge_transport_failure, CapsuleProvider, Confined, ProviderBridge,
    ProviderConfig as BridgeProviderConfig,
};
pub use bridge_protocol::{provider_scheme_interned, reserve_provider_scheme};
#[cfg(unix)]
pub use chain_resolver::{ChainHelper, RestartFailure};
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub use checked_executable::recover_verified_copies;
#[cfg(target_os = "macos")]
pub use checked_executable::CheckedCopy;
pub use checked_executable::{CheckedExecutable, PreparedExecutable};
#[cfg(unix)]
pub use elastos_provider_fence::{browser_disks, key_beside, FencePlan, HelperGrants, ProcessEnd};
pub use registry::{
    decode_provider_stream_payload, scheme_is_reserved, EntryType, LocalIpfsCapacityObservation,
    ModelRefreshError, Provider, ProviderByteRange, ProviderCarrierInvoker, ProviderCarrierRoute,
    ProviderError, ProviderInvocation, ProviderInvocationTransport, ProviderProgress,
    ProviderRegistration, ProviderRegistry, ProviderStreamOptions, ProviderStreamRead,
    ProviderStreamSession, ProviderTransfer, PublicIpfsOp, ResourceAction, ResourceEntry,
    ResourceRequest, ResourceResponse, PUBLIC_IPFS_TARGET, RESERVED_RUNTIME_PROVIDER_TARGETS,
    RESERVED_SCHEMES, RESERVED_SUB_NAMES, STAGED_CONTENT_PUBLISH_OP,
};

#[cfg(unix)]
pub mod host_executable;
#[cfg(unix)]
pub mod installed_release;

pub mod release_admission;
