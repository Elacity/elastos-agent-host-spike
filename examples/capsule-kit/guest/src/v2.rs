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

/// Reads a whole object of at most `cap` bytes in reads of at most `chunk`
/// bytes, then awaits its trailer. Bytes are returned only after the stream
/// closed and the trailer succeeded; overflow, cancellation or a failed
/// trailer return the error, and the bytes that arrived are dropped unused.
pub async fn read_bounded<S: ByteStream>(
    mut stream: S,
    trailer: impl std::future::Future<Output = Result<(), BusError>>,
    cap: usize,
    chunk: usize,
) -> Result<Vec<u8>, BusError> {
    let mut bytes = Vec::new();
    loop {
        // One byte past the cap is enough to see an overflow.
        let limit = chunk.max(1).min((cap - bytes.len()).saturating_add(1));
        let (end, part) = stream.read(limit).await;
        if part.len() > cap - bytes.len() {
            return Err(BusError::Invalid(format!(
                "more than the {cap} bytes asked for arrived; none are used"
            )));
        }
        bytes.extend_from_slice(&part);
        match end {
            StreamEnd::More => {}
            StreamEnd::Closed => break,
            StreamEnd::Cancelled => {
                return Err(BusError::Unavailable("the read was cancelled".into()))
            }
        }
    }
    // Only the trailer says whether these bytes are the whole object.
    trailer.await?;
    Ok(bytes)
}

/// Limits shared with the Bus v2 storage range contract.
pub const MAX_RANGE_READ_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_RANGE_PARAMS_BYTES: usize = 256;
pub const MAX_REVISION_BYTES: usize = 128;

/// A storage window, clipped at EOF, under the caller's existing grant.
pub struct RangeRequest<'a> {
    pub resource: &'a str,
    pub grant: &'a str,
    pub offset: u64,
    pub length: usize,
    pub if_revision: Option<&'a str>,
}

/// The binding adapter sends these fields through providers.invoke without a body.
pub struct RangeInvoke {
    pub resource: String,
    pub operation: &'static str,
    pub grant: String,
    pub params: Vec<u8>,
}

/// The adapter preserves InvokeStatus.status and both read resources.
pub struct OpenedRead<S, F> {
    pub status: String,
    pub stream: S,
    pub trailer: F,
}

/// Bytes become usable only after the revision, stream and trailer pass.
#[derive(Debug)]
pub struct RangeRead {
    pub bytes: Vec<u8>,
    pub revision: String,
}

fn valid_revision(revision: &str) -> bool {
    !revision.is_empty()
        && revision.len() <= MAX_REVISION_BYTES
        && revision.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

/// Read [offset, offset + length), checking bounds before calling the transport.
/// A revision mismatch is refused before reading any bytes. Every later error
/// drops the partial window; the stream limit is length even when cap is wider.
pub async fn read_range<T, S, F, E>(
    transport: &mut T,
    request: RangeRequest<'_>,
    cap: usize,
    chunk: usize,
) -> Result<RangeRead, BusError>
where
    T: Transport<Request = RangeInvoke, Response = OpenedRead<S, F>>,
    S: ByteStream,
    F: std::future::IntoFuture<Output = Result<(), E>>,
    E: Into<BusError>,
{
    if request.resource.is_empty() {
        return Err(BusError::Invalid("a range read needs a resource".into()));
    }
    if request.grant.is_empty() {
        return Err(BusError::Denied("a range read needs a grant".into()));
    }
    if request.length == 0 || request.length > cap.min(MAX_RANGE_READ_BYTES) {
        return Err(BusError::Invalid("range length is outside the cap".into()));
    }
    request
        .offset
        .checked_add(request.length as u64)
        .ok_or_else(|| BusError::Invalid("offset + length overflow".into()))?;
    if request.if_revision.is_some_and(|rev| !valid_revision(rev)) {
        return Err(BusError::Invalid("invalid if_revision".into()));
    }
    let mut params = serde_json::json!({
        "offset": request.offset,
        "length": request.length,
    });
    if let Some(revision) = request.if_revision {
        params["if_revision"] = revision.into();
    }
    let params = params.to_string().into_bytes();
    if params.len() > MAX_RANGE_PARAMS_BYTES {
        return Err(BusError::Invalid("range params exceed 256 bytes".into()));
    }
    let opened = transport
        .call(RangeInvoke {
            resource: request.resource.into(),
            operation: "read",
            grant: request.grant.into(),
            params,
        })
        .await?;
    let revision = opened
        .status
        .strip_prefix("ok;revision=")
        .filter(|rev| valid_revision(rev))
        .ok_or_else(|| BusError::Invalid("ranged read needs a valid revision status".into()))?;
    if request
        .if_revision
        .is_some_and(|expected| expected != revision)
    {
        return Err(BusError::Conflict(
            "stale_revision: returned revision differs".into(),
        ));
    }
    let bytes = read_bounded(
        opened.stream,
        async { opened.trailer.await.map_err(Into::into) },
        request.length,
        chunk,
    )
    .await?;
    Ok(RangeRead {
        bytes,
        revision: revision.into(),
    })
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
