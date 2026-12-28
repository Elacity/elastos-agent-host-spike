//! The one topic read rule above every Carrier backend: cursor peek, ack and
//! recv, topic listing and health over the retained topic buffers. A backend
//! fills the buffers; join and leave stay under its own state lock.

use super::*;

/// Lent while the backend's state lock is held: state, then buffers, then cursors.
pub(super) struct TopicStore<'a> {
    pub(super) topics: &'a BTreeMap<String, TopicEntry>,
    pub(super) buffers: &'a Mutex<HashMap<String, TopicBuffer>>,
    pub(super) cursors: &'a Mutex<HashMap<(String, String), GossipConsumerCursor>>,
    pub(super) peers: &'a Mutex<Vec<String>>,
    pub(super) topic_peers: &'a Mutex<HashMap<String, HashSet<String>>>,
}

impl TopicStore<'_> {
    /// The topic of published apps is Home's own. Nobody joined it by name.
    fn joined(&self, topic: &str) -> Option<&TopicEntry> {
        self.topics.get(topic).filter(|_| topic != TOPIC)
    }
}

pub(super) async fn read_topic(
    state: TopicStore<'_>,
    op: &str,
    request: &serde_json::Value,
) -> std::result::Result<serde_json::Value, ProviderError> {
    match op {
        "gossip_peek" => {
            let (topic_name, consumer_id) = match parse_gossip_cursor_identity(request) {
                Ok(identity) => identity,
                Err(error) => return Ok(error),
            };
            let limit = match parse_gossip_peek_limit(request) {
                Ok(limit) => limit,
                Err(error) => return Ok(error),
            };
            if state.joined(&topic_name).is_none() {
                return Ok(gossip_cursor_error(
                    "not_joined",
                    "gossip topic is not joined",
                ));
            }

            let buffers = state.buffers.lock().await;
            let Some(buffer) = buffers.get(&topic_name) else {
                return Ok(gossip_cursor_error(
                    "missing_topic_buffer",
                    "joined gossip topic has no buffer",
                ));
            };
            let Some(buffer_tail) = buffer.base_index.checked_add(buffer.messages.len() as u64)
            else {
                return Ok(gossip_cursor_error(
                    "invalid_topic_buffer",
                    "gossip topic buffer cursor overflow",
                ));
            };

            let mut cursors = state.cursors.lock().await;
            let cursor_key = (topic_name, consumer_id);
            if let Err(error) = evict_gossip_cursors_for_new_consumer(&mut cursors, &cursor_key) {
                return Ok(error);
            }
            let cursor = cursors
                .entry(cursor_key)
                .or_insert_with(|| GossipConsumerCursor::at(buffer.base_index));
            cursor.normalize_to(buffer.base_index);
            if cursor.position > buffer_tail {
                return Ok(gossip_cursor_error(
                    "invalid_cursor_state",
                    "consumer cursor is beyond the gossip buffer tail",
                ));
            }

            let start = (cursor.position - buffer.base_index) as usize;
            let outstanding = cursor.outstanding_peek();
            let batch_limit = match outstanding {
                Some(peek) if peek.limit != limit => {
                    return Ok(gossip_cursor_error(
                        "peek_limit_conflict",
                        "retry limit must match the outstanding gossip peek limit",
                    ))
                }
                Some(peek)
                    if peek.range.cursor == cursor.position
                        && peek.range.next_cursor >= peek.range.cursor
                        && peek.range.next_cursor <= buffer_tail =>
                {
                    (peek.range.next_cursor - peek.range.cursor) as usize
                }
                Some(_) => {
                    return Ok(gossip_cursor_error(
                        "invalid_cursor_state",
                        "outstanding gossip peek range is inconsistent with the buffer",
                    ))
                }
                None => limit,
            };
            let messages = match bounded_gossip_peek_prefix(
                buffer
                    .messages
                    .iter()
                    .enumerate()
                    .skip(start)
                    .map(|(index, message)| (message, frame_home_at(buffer, index))),
                batch_limit,
            ) {
                Ok(messages) => messages,
                Err(()) => {
                    return Ok(gossip_cursor_error(
                        "peek_frame_too_large",
                        "first retained gossip frame exceeds the encoded batch byte limit",
                    ))
                }
            };
            let scanned = messages.len();
            if outstanding.is_some() && scanned != batch_limit {
                return Ok(gossip_cursor_error(
                    "invalid_cursor_state",
                    "outstanding gossip peek range is no longer fully retained",
                ));
            }
            let next_cursor = cursor.position + scanned as u64;
            cursor.state = CursorState::PendingAck {
                peek: OutstandingGossipPeek {
                    range: GossipCursorRange {
                        cursor: cursor.position,
                        next_cursor,
                    },
                    limit,
                },
                last_acknowledged: cursor.last_acknowledged(),
            };
            let visible = messages
                .iter()
                .map(|(message, home)| gossip_recv_message(message, gossip_shown_sender(home)))
                .collect::<Vec<_>>();

            Ok(gossip_peek_response(
                cursor.position,
                next_cursor,
                &visible,
                limit,
            ))
        }

        "gossip_ack" => {
            let (topic_name, consumer_id) = match parse_gossip_cursor_identity(request) {
                Ok(identity) => identity,
                Err(error) => return Ok(error),
            };
            let acknowledged = match parse_gossip_ack_range(request) {
                Ok(range) => range,
                Err(error) => return Ok(error),
            };
            if state.joined(&topic_name).is_none() {
                return Ok(gossip_cursor_error(
                    "not_joined",
                    "gossip topic is not joined",
                ));
            }

            let buffers = state.buffers.lock().await;
            let Some(buffer) = buffers.get(&topic_name) else {
                return Ok(gossip_cursor_error(
                    "missing_topic_buffer",
                    "joined gossip topic has no buffer",
                ));
            };
            let Some(buffer_tail) = buffer.base_index.checked_add(buffer.messages.len() as u64)
            else {
                return Ok(gossip_cursor_error(
                    "invalid_topic_buffer",
                    "gossip topic buffer cursor overflow",
                ));
            };
            if acknowledged.next_cursor < acknowledged.cursor {
                return Ok(gossip_cursor_error(
                    "backward_ack",
                    "next_cursor must not precede cursor",
                ));
            }
            if acknowledged.next_cursor > buffer_tail {
                return Ok(gossip_cursor_error(
                    "ack_beyond_tail",
                    "next_cursor exceeds the current gossip buffer tail",
                ));
            }

            let mut cursors = state.cursors.lock().await;
            let cursor_key = (topic_name, consumer_id);
            let Some(cursor) = cursors.get_mut(&cursor_key) else {
                return Ok(gossip_cursor_error(
                    "unknown_cursor",
                    "gossip acknowledgement requires an existing consumer cursor",
                ));
            };
            let acknowledges_current_peek =
                cursor.outstanding_peek().map(|peek| peek.range) == Some(acknowledged);
            if !acknowledges_current_peek && cursor.last_acknowledged() == Some(acknowledged) {
                return Ok(serde_json::json!({
                    "status":"ok",
                    "data":{
                        "cursor": acknowledged.cursor,
                        "next_cursor": acknowledged.next_cursor,
                        "advanced": false
                    }
                }));
            }
            cursor.normalize_to(buffer.base_index);
            if cursor.position > buffer_tail {
                return Ok(gossip_cursor_error(
                    "invalid_cursor_state",
                    "consumer cursor is beyond the gossip buffer tail",
                ));
            }
            if acknowledged.cursor != cursor.position {
                return Ok(gossip_cursor_error(
                    "cursor_conflict",
                    "acknowledgement cursor does not match the current consumer cursor",
                ));
            }
            if cursor.outstanding_peek().map(|peek| peek.range) != Some(acknowledged) {
                return Ok(gossip_cursor_error(
                    "unobserved_ack_range",
                    "acknowledgement must match the exact outstanding gossip peek range",
                ));
            }

            let advanced = acknowledged.next_cursor > acknowledged.cursor;
            cursor.position = acknowledged.next_cursor;
            cursor.state = CursorState::Acknowledged(acknowledged);

            Ok(serde_json::json!({
                "status":"ok",
                "data":{
                    "cursor": acknowledged.cursor,
                    "next_cursor": acknowledged.next_cursor,
                    "advanced": advanced
                }
            }))
        }

        "gossip_recv" => {
            let topic_name = request["topic"].as_str().unwrap_or_default();
            let limit = request["limit"].as_u64().unwrap_or(50) as usize;
            let consumer_id = request
                .get("consumer_id")
                .and_then(|v| v.as_str())
                .unwrap_or("default")
                .to_string();
            // Skip this Home. The id is its DID, or the hex form of that key.
            // A payload sender_id does not match. A local insert is this Home
            // even though recv shows no sender.
            let skip_sender_id = request
                .get("skip_sender_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();

            let buffers = state.buffers.lock().await;
            let buf = match buffers.get(topic_name) {
                Some(b) => b,
                None => {
                    return Ok(serde_json::json!({
                        "status":"ok",
                        "data":{"messages":[],"scanned":0,"limit":limit,"next_cursor":null}
                    }))
                }
            };

            let mut cursors = state.cursors.lock().await;
            let cursor_key = (topic_name.to_string(), consumer_id);
            if let Err(error) = evict_gossip_cursors_for_new_consumer(&mut cursors, &cursor_key) {
                return Ok(error);
            }
            let cursor = cursors
                .entry(cursor_key)
                .or_insert_with(|| GossipConsumerCursor::at(buf.base_index));

            let start = if cursor.position >= buf.base_index {
                (cursor.position - buf.base_index) as usize
            } else {
                0
            };

            let window: Vec<_> = buf
                .messages
                .iter()
                .enumerate()
                .skip(start)
                .take(limit)
                .map(|(index, message)| (message, frame_home_at(buf, index)))
                .collect();
            let count = window.len();
            let messages: Vec<serde_json::Value> = window
                .into_iter()
                .filter(|(_, home)| {
                    skip_sender_id.is_empty() || !gossip_frame_matches_skip(home, &skip_sender_id)
                })
                .map(|(message, home)| gossip_recv_message(message, gossip_shown_sender(&home)))
                .collect();

            let next_cursor = buf.base_index + start as u64 + count as u64;
            cursor.position = next_cursor;
            cursor.state = CursorState::Idle;

            Ok(serde_json::json!({
                "status":"ok",
                "data":{
                    "messages": messages,
                    "scanned": count,
                    "limit": limit,
                    "next_cursor": next_cursor
                }
            }))
        }

        "list_peers" => {
            let peers = state.peers.lock().await.clone();
            Ok(serde_json::json!({"status":"ok","data":{"peers": peers}}))
        }

        "list_topics" => {
            let topics: Vec<&String> = state
                .topics
                .iter()
                .filter(|(topic, entry)| {
                    topic.as_str() != TOPIC
                        && !topic.starts_with("__elastos_internal/")
                        && entry.is_active()
                })
                .map(|(topic, _)| topic)
                .collect();
            Ok(serde_json::json!({"status":"ok","data":{"topics": topics}}))
        }

        "list_topic_peers" => {
            let topic_name = request["topic"].as_str().unwrap_or_default();
            if topic_name.is_empty() {
                return Ok(
                    serde_json::json!({"status":"error","code":"missing_topic","message":"topic required"}),
                );
            }
            let mut peers: Vec<String> = state
                .topic_peers
                .lock()
                .await
                .get(topic_name)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect();
            peers.sort();
            Ok(serde_json::json!({"status":"ok","data":{"topic": topic_name, "peers": peers}}))
        }

        // Runtime-only, like `gossip_peek`: capsule resources never name it.
        "gossip_topic_health" => {
            let topic_name = request["topic"].as_str().unwrap_or_default();
            let Some(entry) = state.joined(topic_name) else {
                return Ok(gossip_cursor_error(
                    "not_joined",
                    "gossip topic is not joined",
                ));
            };
            let peer_count = state
                .topic_peers
                .lock()
                .await
                .get(topic_name)
                .map_or(0, HashSet::len);
            let received_frames = state
                .buffers
                .lock()
                .await
                .get(topic_name)
                .map_or(0, |buffer| buffer.remote_frames);
            Ok(serde_json::json!({"status":"ok","data":{
                "topic": topic_name,
                "peer_count": peer_count,
                "received_frames": received_frames,
                "receiver_alive": entry.receiver_alive(),
            }}))
        }

        _ => Ok(
            serde_json::json!({"status":"error","code":"unknown_op","message": format!("unknown: {}", op)}),
        ),
    }
}
