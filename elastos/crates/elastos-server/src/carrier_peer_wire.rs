//! The one provider-invoke exchange on a Carrier peer stream: the request
//! line, the reply bound that applies to it, and the bounded reply read. A
//! backend supplies stream primitives; this module owns the complete exchange.

use super::{
    acquire_content_reply_slots, carrier_answer_read_error, carrier_provider_invoke_message,
    carrier_provider_invoke_result, peer_route, read_budgeted_reply, read_peer_line,
    whole_content_reply_bound, CarrierStreamBusy, CarrierTransportFailure, ProviderInvocation,
    ProviderTransfer, CARRIER_BOUNDED_INVOKE_MAX_RESPONSE_BYTES, CARRIER_PROVIDER_REPLY_MAX_BYTES,
    CARRIER_PROVIDER_REPLY_WAIT, CARRIER_REPLY_BUDGET, CARRIER_WHOLE_CONTENT_REPLY_MAX_BYTES,
};
use anyhow::{Context, Result};
use tokio::io::AsyncWriteExt as _;
use tokio::io::BufReader;

/// Every backend exchanges provider messages through this policy-owned path.
pub(super) async fn exchange<B: peer_route::CarrierPeerRoute>(
    client: &B::Client,
    invocation: &ProviderInvocation,
    request: serde_json::Value,
    opened: &std::sync::atomic::AtomicBool,
) -> Result<serde_json::Value> {
    // Whole-content calls take their reply slot after the connection exists.
    // The guard keeps that wait from looking idle. It does not take a stream
    // permit: this exchange acquires one permit, in open.
    let _guard = B::guard_client(client)
        .await
        .context(CarrierTransportFailure)?;
    let (whole_content, reply_bound) = provider_reply_bound(invocation, &request);
    let _content_slots = if whole_content {
        Some(acquire_content_reply_slots(B::client_key(client)).await?)
    } else {
        None
    };
    // A full local permit set is not a dead connection. Other open failures are.
    let (mut send, recv) = match B::open(client).await {
        Ok(stream) => stream,
        Err(err) if err.downcast_ref::<CarrierStreamBusy>().is_some() => return Err(err),
        Err(err) => Err(err.context(CarrierTransportFailure))?,
    };
    // The caller's answer deadline may already be running. It resets the
    // connection only after open returns. Until then the backend is still
    // inside open: a local permit wait, or on libp2p the remote stream
    // negotiation. Neither of those has finished a stream.
    opened.store(true, std::sync::atomic::Ordering::Release);
    let bytes = provider_invoke_line(invocation, request)?;
    send.write_all(&bytes)
        .await
        .context(CarrierTransportFailure)?;
    B::finish(&mut send)
        .await
        .context(CarrierTransportFailure)?;
    read_provider_reply(recv, reply_bound).await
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

/// The request line of one invocation; the backend writes it and finishes.
fn provider_invoke_line(
    invocation: &ProviderInvocation,
    request: serde_json::Value,
) -> Result<Vec<u8>> {
    let msg = carrier_provider_invoke_message(invocation, request);
    let mut bytes = serde_json::to_vec(&msg)?;
    bytes.push(b'\n');
    Ok(bytes)
}

async fn read_provider_reply<R: tokio::io::AsyncRead + Unpin>(
    recv: R,
    reply_bound: Option<u64>,
) -> Result<serde_json::Value> {
    let mut reader = BufReader::new(recv);
    let (line, _budget) = if let Some(limit) = reply_bound {
        let line = read_peer_line(&mut reader, limit, CARRIER_PROVIDER_REPLY_WAIT).await;
        (line, None)
    } else {
        match read_budgeted_reply(
            &mut reader,
            CARRIER_PROVIDER_REPLY_MAX_BYTES,
            CARRIER_PROVIDER_REPLY_WAIT,
            &CARRIER_REPLY_BUDGET,
        )
        .await
        {
            Ok((line, permit)) => (Ok(line), permit),
            Err(err) => (Err(err), None),
        }
    };
    let line = line.map_err(carrier_answer_read_error)?;
    if let Some(limit) = reply_bound {
        anyhow::ensure!(
            line.ends_with('\n'),
            "bounded Carrier provider response exceeds {limit} bytes"
        );
    }
    let response: serde_json::Value = serde_json::from_str(line.trim())?;
    carrier_provider_invoke_result(response)
}
