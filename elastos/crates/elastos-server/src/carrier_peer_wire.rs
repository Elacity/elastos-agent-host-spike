//! The one provider-invoke exchange on a Carrier peer stream: the request
//! line, the reply bound that applies to it, and the bounded reply read. A
//! backend supplies stream primitives; this module owns the complete exchange.

use super::{
    acquire_content_reply_slots, carrier_answer_read_error, carrier_provider_invoke_line,
    carrier_provider_invoke_result, carrier_provider_response_timeout, peer_route,
    read_budgeted_reply, read_peer_line, whole_content_reply_bound, CarrierProviderResponseTimeout,
    CarrierTransportFailure, ProviderInvocation, ProviderTransfer,
    CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES, CARRIER_PROVIDER_REPLY_MAX_BYTES,
    CARRIER_PROVIDER_REPLY_WAIT, CARRIER_REPLY_BUDGET, CARRIER_WHOLE_CONTENT_REPLY_MAX_BYTES,
};
use anyhow::{Context, Result};
use std::time::Duration;
use tokio::io::AsyncWriteExt as _;
use tokio::io::BufReader;

/// Every backend exchanges provider messages through this policy-owned path.
pub(super) async fn exchange<B: peer_route::CarrierPeerRoute>(
    client: &B::Client,
    invocation: &ProviderInvocation,
    request: serde_json::Value,
) -> Result<serde_json::Value> {
    let (whole_content, reply_bound) = provider_reply_bound(invocation, &request);
    let _content_slots = if whole_content {
        Some(acquire_content_reply_slots(B::client_key(client)).await?)
    } else {
        None
    };
    // The request line is checked against the peer request limit before
    // any stream opens.
    let bytes = carrier_provider_invoke_line(invocation, request)?;
    let (mut send, recv) = B::open(client).await.context(CarrierTransportFailure)?;
    send.write_all(&bytes)
        .await
        .context(CarrierTransportFailure)?;
    B::finish(&mut send)
        .await
        .context(CarrierTransportFailure)?;
    // Keep the path observed after this request was written. Publish it
    // only after a valid reply so failed attempts cannot prove a journey.
    let request_used_relay = B::selected_path_is_relay(client);
    // A peer that accepts the stream and never answers fails its candidate
    // instead of stalling the fan-out. Model runs keep the hosted model
    // stream ceiling.
    let reply_wait = if invocation.target == "model" {
        CARRIER_PROVIDER_REPLY_WAIT
    } else {
        carrier_provider_response_timeout()
    };
    // A read that ran out of time is typed, so the fan-out can report
    // "timed out" apart from a transport failure.
    let timed_out = |error: anyhow::Error| {
        tracing::debug!(
            peer = %B::client_peer(client),
            op = %invocation.op,
            timeout_secs = reply_wait.as_secs(),
            "Carrier provider response read timed out"
        );
        error.context(CarrierProviderResponseTimeout {
            op: invocation.op.clone(),
            timeout_secs: reply_wait.as_secs(),
        })
    };
    let result = read_provider_reply(recv, reply_bound, reply_wait, timed_out).await?;
    if let Some(relay) = request_used_relay {
        tracing::debug!(
            target: "elastos_carrier_path",
            route = if relay { "relay" } else { "direct" },
            operation = %invocation.op,
            provider = %invocation.target,
            "Carrier provider request completed"
        );
    }
    Ok(result)
}

/// Whether one invocation is a whole-object content reply, which must hold the
/// shared content reply slots, and the bound its reply is read under.
fn provider_reply_bound(
    invocation: &ProviderInvocation,
    request: &serde_json::Value,
) -> (bool, Option<u64>) {
    let bounded = request.get("bounded_read") == Some(&serde_json::Value::Bool(true));
    // A whole-object content reply arrives as one line, bounded by the
    // shared whole-content limit; only two run at once and one per peer.
    let whole_content = !bounded && invocation.target == "content" && invocation.op == "fetch";
    // A caller that asked for less than the shared limit reads at most that.
    let whole_reply_bound = request
        .get("whole_max_bytes")
        .and_then(serde_json::Value::as_u64)
        .map_or(CARRIER_WHOLE_CONTENT_REPLY_MAX_BYTES, |max_bytes| {
            whole_content_reply_bound(max_bytes).min(CARRIER_WHOLE_CONTENT_REPLY_MAX_BYTES)
        });
    let reply_bound = if invocation.target == crate::collaboration_history::HISTORY_PROVIDER
        && invocation.op == "read"
        && invocation.transfer == ProviderTransfer::Json
    {
        Some(crate::collaboration_history::MAX_HISTORY_CARRIER_REPLY_BYTES as u64)
    } else if invocation.target == crate::collaboration_transport::SHARED_PROVIDER
        && invocation.op == "deliver"
        && invocation.transfer == ProviderTransfer::Json
    {
        Some(crate::collaboration_transport::MAX_SHARED_CARRIER_REPLY_BYTES as u64)
    } else if bounded {
        Some(CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES)
    } else if whole_content {
        Some(whole_reply_bound)
    } else {
        None
    };
    (whole_content, reply_bound)
}

async fn read_provider_reply<R: tokio::io::AsyncRead + Unpin>(
    recv: R,
    reply_bound: Option<u64>,
    reply_wait: Duration,
    timed_out: impl FnOnce(anyhow::Error) -> anyhow::Error,
) -> Result<serde_json::Value> {
    let mut reader = BufReader::new(recv);
    let (line, _budget) = if let Some(limit) = reply_bound {
        let line = read_peer_line(&mut reader, limit, reply_wait).await;
        (line, None)
    } else {
        match read_budgeted_reply(
            &mut reader,
            CARRIER_PROVIDER_REPLY_MAX_BYTES,
            reply_wait,
            &CARRIER_REPLY_BUDGET,
        )
        .await
        {
            Ok((line, permit)) => (Ok(line), permit),
            Err(err) => (Err(err), None),
        }
    };
    let line = line.map_err(|error| {
        let timed_out_read = error.kind() == std::io::ErrorKind::TimedOut;
        let error = carrier_answer_read_error(error);
        if timed_out_read {
            timed_out(error)
        } else {
            error
        }
    })?;
    if let Some(limit) = reply_bound {
        anyhow::ensure!(
            line.ends_with('\n'),
            "bounded Carrier provider response exceeds {limit} bytes"
        );
    }
    let response: serde_json::Value = serde_json::from_str(line.trim())?;
    carrier_provider_invoke_result(response)
}
