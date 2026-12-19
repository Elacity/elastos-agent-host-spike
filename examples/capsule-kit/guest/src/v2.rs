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

/// How one read of a byte stream ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamEnd {
    /// More bytes may follow.
    More,
    /// The writer closed the stream; only the trailer can say it was whole.
    Closed,
    /// The read was cancelled; what arrived is not the object.
    Cancelled,
}

/// A guest's byte stream. Each read should return at most `limit` bytes; the
/// reader refuses any byte past its cap even when a source returns more.
pub trait ByteStream {
    fn read(&mut self, limit: usize) -> impl std::future::Future<Output = (StreamEnd, Vec<u8>)>;
}

/// Identifies who refused the read so guests can keep their own display text
/// for a local limit or cancellation without rewriting a provider's error.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadFailure {
    OverLimit,
    Cancelled,
    Trailer(BusError),
}

impl From<BusError> for ReadFailure {
    fn from(error: BusError) -> Self {
        Self::Trailer(error)
    }
}

/// Reads a whole object of at most `cap` bytes in reads of at most `chunk`
/// bytes, then awaits its trailer. Bytes are returned only after the stream
/// closed and the trailer succeeded; overflow, cancellation or a failed
/// trailer return the error, and the bytes that arrived are dropped unused.
pub async fn read_bounded<S: ByteStream>(
    stream: S,
    trailer: impl std::future::Future<Output = Result<(), BusError>>,
    cap: usize,
    chunk: usize,
) -> Result<Vec<u8>, BusError> {
    read_bounded_with_failure(stream, trailer, cap, chunk)
        .await
        .map_err(|failure| match failure {
            ReadFailure::OverLimit => BusError::Invalid(format!(
                "more than the {cap} bytes asked for arrived; none are used"
            )),
            ReadFailure::Cancelled => BusError::Unavailable("the read was cancelled".into()),
            ReadFailure::Trailer(error) => error,
        })
}

/// The same bounded reader, with local failures distinct from trailer errors.
pub async fn read_bounded_with_failure<S: ByteStream>(
    mut stream: S,
    trailer: impl std::future::Future<Output = Result<(), BusError>>,
    cap: usize,
    chunk: usize,
) -> Result<Vec<u8>, ReadFailure> {
    let mut bytes = Vec::new();
    loop {
        // One byte past the cap is enough to see an overflow.
        let limit = chunk.max(1).min((cap - bytes.len()).saturating_add(1));
        let (end, part) = stream.read(limit).await;
        if part.len() > cap - bytes.len() {
            return Err(ReadFailure::OverLimit);
        }
        bytes.extend_from_slice(&part);
        match end {
            StreamEnd::More => {}
            StreamEnd::Closed => break,
            StreamEnd::Cancelled => {
                return Err(ReadFailure::Cancelled);
            }
        }
    }
    // Only the trailer says whether these bytes are the whole object.
    trailer.await?;
    Ok(bytes)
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

/// Adapt a guest-owned byte reader without importing its generated bindings.
#[macro_export]
macro_rules! v2_byte_stream {
    ($name:ident, $reader:ty, $result:path) => {
        struct $name($reader);
        impl $crate::v2::ByteStream for $name {
            async fn read(&mut self, limit: usize) -> ($crate::v2::StreamEnd, Vec<u8>) {
                use $crate::v2::StreamEnd;
                use $result as Result;
                let (result, chunk) = self.0.read(Vec::with_capacity(limit)).await;
                let end = match result {
                    Result::Complete(_) => StreamEnd::More,
                    Result::Dropped => StreamEnd::Closed,
                    Result::Cancelled => StreamEnd::Cancelled,
                };
                (end, chunk)
            }
        }
    };
}

/// Adapt a guest-owned event reader to the resident loop.
#[macro_export]
macro_rules! v2_event_stream {
    ($name:ident, $reader:ty, $event:ty) => {
        struct $name($reader);
        impl $crate::v2::resident::Events for $name {
            type Event = $event;
            async fn next(&mut self) -> Option<Self::Event> {
                self.0.next().await
            }
        }
    };
}
