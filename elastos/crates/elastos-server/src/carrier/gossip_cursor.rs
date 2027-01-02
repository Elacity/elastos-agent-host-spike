use super::*;

pub(super) fn gossip_cursor_error(code: &str, message: &str) -> serde_json::Value {
    serde_json::json!({"status":"error","code":code,"message":message})
}

pub(super) fn parse_gossip_cursor_identity(
    request: &serde_json::Value,
) -> std::result::Result<(String, String), serde_json::Value> {
    let topic = request
        .get("topic")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| gossip_cursor_error("invalid_topic", "topic must be a string"))?;
    if topic != topic.trim()
        || topic.chars().any(char::is_control)
        || validate_carrier_gossip_topic(topic).is_err()
    {
        return Err(gossip_cursor_error(
            "invalid_topic",
            "topic must be non-empty, canonical, and within the topic bound",
        ));
    }

    let consumer_id = request
        .get("consumer_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            gossip_cursor_error("invalid_consumer_id", "consumer_id must be a string")
        })?;
    if consumer_id.is_empty()
        || consumer_id != consumer_id.trim()
        || consumer_id.len() > GOSSIP_CURSOR_MAX_CONSUMER_ID_BYTES
        || consumer_id.chars().any(char::is_control)
    {
        return Err(gossip_cursor_error(
            "invalid_consumer_id",
            "consumer_id must be non-empty, canonical, and within the consumer bound",
        ));
    }

    Ok((topic.to_string(), consumer_id.to_string()))
}

pub(super) fn parse_gossip_peek_limit(
    request: &serde_json::Value,
) -> std::result::Result<usize, serde_json::Value> {
    let limit = request
        .get("limit")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| gossip_cursor_error("invalid_limit", "limit must be an integer"))?;
    if limit == 0 || limit > GOSSIP_PEEK_MAX_MESSAGES as u64 {
        return Err(gossip_cursor_error(
            "invalid_limit",
            "limit must be within the bounded gossip peek range",
        ));
    }
    Ok(limit as usize)
}

pub(super) fn parse_gossip_ack_range(
    request: &serde_json::Value,
) -> std::result::Result<GossipCursorRange, serde_json::Value> {
    let cursor = request
        .get("cursor")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| gossip_cursor_error("invalid_cursor", "cursor must be an integer"))?;
    let next_cursor = request
        .get("next_cursor")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| {
            gossip_cursor_error("invalid_next_cursor", "next_cursor must be an integer")
        })?;
    Ok(GossipCursorRange {
        cursor,
        next_cursor,
    })
}

struct BoundedJsonByteCounter {
    bytes: usize,
    max_bytes: usize,
}

impl std::io::Write for BoundedJsonByteCounter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let Some(next) = self.bytes.checked_add(bytes.len()) else {
            return Err(std::io::Error::other("JSON byte count overflow"));
        };
        if next > self.max_bytes {
            return Err(std::io::Error::other("JSON byte limit exceeded"));
        }
        self.bytes = next;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) fn gossip_peek_response(
    cursor: u64,
    next_cursor: u64,
    messages: &[serde_json::Value],
    limit: usize,
) -> serde_json::Value {
    serde_json::json!({
        "status":"ok",
        "data":{
            "cursor": cursor,
            "next_cursor": next_cursor,
            "messages": messages,
            "scanned": messages.len(),
            "limit": limit
        }
    })
}

fn gossip_peek_response_envelope_max_bytes() -> usize {
    let response = gossip_peek_response(u64::MAX, u64::MAX, &[], usize::MAX);
    let mut counter = BoundedJsonByteCounter {
        bytes: 0,
        max_bytes: usize::MAX,
    };
    if serde_json::to_writer(&mut counter, &response).is_err() {
        return GOSSIP_PEEK_MAX_BATCH_BYTES;
    }
    counter.bytes.saturating_sub(2) // Exclude the empty messages array itself.
}

pub(super) fn bounded_gossip_peek_prefix<'a>(
    messages: impl Iterator<Item = (&'a GossipMessage, GossipFrameHome)>,
    limit: usize,
) -> std::result::Result<Vec<(&'a GossipMessage, GossipFrameHome)>, ()> {
    let mut selected = Vec::with_capacity(limit);
    let Some(encoded_messages_limit) =
        GOSSIP_PEEK_MAX_BATCH_BYTES.checked_sub(gossip_peek_response_envelope_max_bytes())
    else {
        return Err(());
    };
    let mut encoded_batch_bytes = 2_usize; // JSON array brackets.
    for (message, home) in messages.take(limit) {
        let separator_bytes = usize::from(!selected.is_empty());
        let Some(message_limit) = encoded_messages_limit
            .checked_sub(encoded_batch_bytes)
            .and_then(|remaining| remaining.checked_sub(separator_bytes))
        else {
            if selected.is_empty() {
                return Err(());
            }
            break;
        };
        let mut counter = BoundedJsonByteCounter {
            bytes: 0,
            max_bytes: message_limit,
        };
        let visible = gossip_recv_message(message, gossip_shown_sender(&home));
        if serde_json::to_writer(&mut counter, &visible).is_err() {
            if selected.is_empty() {
                return Err(());
            }
            break;
        }
        // Peek returns the visible frame. A direct Home DID can be longer
        // than the stored sender_id, so that JSON counts. The stored frame
        // can be longer than the frame peek shows, so that length counts too.
        let counted = counter.bytes.max(gossip_message_encoded_len(message));
        if counted > message_limit {
            if selected.is_empty() {
                return Err(());
            }
            break;
        }
        encoded_batch_bytes += separator_bytes + counted;
        selected.push((message, home));
    }
    Ok(selected)
}
