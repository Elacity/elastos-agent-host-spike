//! The one-shot viewers use the core package. Keep their parsers synchronous
//! and finish each streamed call, including its trailer, before returning.

use crate::wit::elastos::core::types::BusError;
use crate::wit::elastos::core::{capabilities, providers, runtime, types};
use crate::{v2, App, Bus, BusFailure, CallError, InvokeReply, Refusal};
use wit_bindgen::{block_on, StreamReader, StreamResult};

pub const EXPECTED_RUNTIME_ABI: &str = "elastos:core@0.1.0";
pub type Events = StreamReader<types::Event>;

crate::v2_error_conversions!(BusError);
crate::v2_byte_stream!(Bytes, StreamReader<u8>, StreamResult);

pub struct WitBus {
    listing_limit: u64,
    // The launch bridge only serves whole objects. Keep one for successive
    // windows (listing chunks, image headers and JPEG segment probes).
    launch: Option<(String, String, Vec<u8>)>,
}

impl WitBus {
    pub fn new(listing_limit: u64) -> Self {
        Self {
            listing_limit,
            launch: None,
        }
    }
}

pub fn to_wit(failure: BusFailure) -> BusError {
    failure.into()
}

fn invoke(
    resource: &str,
    operation: &str,
    params: Vec<u8>,
    grant: &str,
    cap: usize,
) -> Result<InvokeReply, BusFailure> {
    let request = types::InvokeRequest {
        resource: resource.to_string(),
        operation: operation.to_string(),
        params,
        grant: Some(grant.to_string()),
    };
    block_on(async {
        let (status, stream, trailer) = providers::invoke(request, None).await?;
        let body = v2::read_bounded(
            Bytes(stream),
            async { trailer.await.map_err(Into::into) },
            cap,
            crate::READ_CHUNK_BYTES as usize,
        )
        .await?;
        Ok(InvokeReply {
            status: status.status,
            body,
        })
    })
}

impl Bus for WitBus {
    fn request(
        &mut self,
        resource: &str,
        action: &str,
        reason: &str,
    ) -> Result<String, BusFailure> {
        block_on(capabilities::request(
            resource.to_string(),
            vec![action.to_string()],
            reason.to_string(),
        ))
        .map(|grant| grant.id)
        .map_err(Into::into)
    }

    fn read_bytes(
        &mut self,
        uri: &str,
        grant: &str,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>, CallError> {
        let cap = usize::try_from(length)
            .map_err(|_| CallError::Shape("read length is too large".into()))?;
        if let Some(path) = uri
            .strip_prefix("localhost://launch/content/")
            .or_else(|| uri.strip_prefix("elastos://launch/content/"))
        {
            if !matches!(&self.launch, Some((name, token, _)) if name == uri && token == grant) {
                self.launch = None;
                let limit = if path.is_empty() {
                    self.listing_limit
                } else {
                    16 * 1024 * 1024
                };
                let params = serde_json::json!({ "max_bytes": limit });
                let reply = invoke(
                    uri,
                    "read",
                    params.to_string().into_bytes(),
                    grant,
                    usize::try_from(limit)
                        .map_err(|_| CallError::Shape("launch read limit is too large".into()))?,
                )
                .map_err(CallError::Bus)?;
                self.launch = Some((uri.into(), grant.into(), reply.body));
            }
            let (_, _, bytes) = self.launch.as_ref().unwrap();
            let start = usize::try_from(offset).unwrap_or(usize::MAX);
            let rest = bytes.get(start..).unwrap_or_default();
            return Ok(rest[..rest.len().min(cap)].to_vec());
        }
        let params = serde_json::json!({ "offset": offset, "length": length });
        invoke(uri, "read", params.to_string().into_bytes(), grant, cap)
            .map(|reply| reply.body)
            .map_err(CallError::Bus)
    }

    fn invoke(
        &mut self,
        resource: &str,
        operation: &str,
        body: &[u8],
        grant: &str,
    ) -> Result<InvokeReply, BusFailure> {
        // Write and digest replies are JSON within one bridge frame.
        invoke(resource, operation, body.to_vec(), grant, 1024 * 1024)
    }
}

pub fn runtime_abi() -> String {
    runtime::info().abi
}

/// `lifecycle.run`: checks the Runtime's ABI, runs `run` over the real Bus,
/// and turns a refusal into the `bus-error` Runtime receives.
pub fn lifecycle_run(
    app: &App,
    run: impl FnOnce(&mut dyn Bus) -> Result<(), Refusal>,
) -> Result<(), types::BusError> {
    let abi = runtime_abi();
    if abi != EXPECTED_RUNTIME_ABI {
        return Err(types::BusError::Invalid(format!(
            "{} requires {EXPECTED_RUNTIME_ABI}, received {abi}",
            app.name
        )));
    }
    run(&mut WitBus::new(app.max_input_bytes))
        .map_err(|refusal| to_wit(refusal.to_bus_failure(app)))
}
