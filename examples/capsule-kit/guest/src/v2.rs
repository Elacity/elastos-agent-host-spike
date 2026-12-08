//! Contract-neutral Bus v2 seam. Each guest owns its WIT bindings and resources.

/// A refusal keeps the Bus v2 variant and the complete reason from Runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BusError {
    Denied(String),
    NotFound(String),
    Invalid(String),
    Unavailable(String),
    Timeout(String),
    Conflict(String),
    Internal(String),
}

/// An async call seam; adapters own request, response, stream and event types.
/// Native tests can supply a fake without bindings or an async runtime.
pub trait Transport {
    type Request;
    type Response;
    fn call(
        &mut self,
        request: Self::Request,
    ) -> impl std::future::Future<Output = Result<Self::Response, BusError>>;
}

/// Implement lossless conversions for a guest's local generated BusError type.
/// Both matches are exhaustive so a contract change requires an adapter update.
#[macro_export]
macro_rules! v2_error_conversions {
    ($wire:ident) => {
        impl From<$wire> for $crate::v2::BusError {
            fn from(error: $wire) -> Self {
                match error {
                    $wire::Denied(reason) => Self::Denied(reason),
                    $wire::NotFound(reason) => Self::NotFound(reason),
                    $wire::Invalid(reason) => Self::Invalid(reason),
                    $wire::Unavailable(reason) => Self::Unavailable(reason),
                    $wire::Timeout(reason) => Self::Timeout(reason),
                    $wire::Conflict(reason) => Self::Conflict(reason),
                    $wire::Internal(reason) => Self::Internal(reason),
                }
            }
        }
        impl From<$crate::v2::BusError> for $wire {
            fn from(error: $crate::v2::BusError) -> Self {
                match error {
                    $crate::v2::BusError::Denied(reason) => Self::Denied(reason),
                    $crate::v2::BusError::NotFound(reason) => Self::NotFound(reason),
                    $crate::v2::BusError::Invalid(reason) => Self::Invalid(reason),
                    $crate::v2::BusError::Unavailable(reason) => Self::Unavailable(reason),
                    $crate::v2::BusError::Timeout(reason) => Self::Timeout(reason),
                    $crate::v2::BusError::Conflict(reason) => Self::Conflict(reason),
                    $crate::v2::BusError::Internal(reason) => Self::Internal(reason),
                }
            }
        }
    };
}

/// The resident loop: events until the host closes them, then one cleanup.
pub mod resident;
