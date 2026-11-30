//! The one provider-invoke exchange on a Carrier peer stream: the request
//! line, the reply bound that applies to it, and the bounded reply read. A
//! backend opens the stream, writes the line and finishes; it copies none of it.

use super::*;

/// Whether one invocation is a whole-object content reply, which must hold the
/// shared content reply slots, and the bound its reply is read under.
pub(super) fn provider_reply_bound(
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
pub(super) fn provider_invoke_line(
    invocation: &ProviderInvocation,
    request: serde_json::Value,
) -> Result<Vec<u8>> {
    let msg = carrier_provider_invoke_message(invocation, request);
    let mut bytes = serde_json::to_vec(&msg)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(super) async fn read_provider_reply<R: tokio::io::AsyncRead + Unpin>(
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
