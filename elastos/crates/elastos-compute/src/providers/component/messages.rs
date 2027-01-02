//! The messages that an app sends and receives.

use super::*;

pub(super) fn messaging_error_from_code(code: &str, message: String) -> V2MessagingError {
    match code {
        "no_capability"
        | "missing_token"
        | "invalid_token"
        | "capability_denied"
        | "manifest_capability_denied"
        | "denied" => V2MessagingError::NoCapability(message),
        "payload_too_large" => V2MessagingError::PayloadTooLarge(message),
        "busy" => V2MessagingError::Busy(message),
        "offline" | "stopped" => V2MessagingError::Offline(message),
        "timeout" => V2MessagingError::Timeout(message),
        "unreachable" | "unavailable" | "provider_error" => V2MessagingError::Unreachable(message),
        _ => V2MessagingError::Rejected(message),
    }
}

/// Whether the bridge had taken the call and then gave no answer. A message
/// may then have arrived.
pub(super) fn broke_off_on_its_way(raw: &HostAnswer) -> bool {
    matches!(raw, Err(why) if why == "timeout" || why == "panicked")
}

pub(super) struct PendingMessaging {
    pub(super) bridge: OpenBridge,
    /// None for a call that needs no right.
    pub(super) grant: Option<String>,
    pub(super) _hold: super::super::bus2_stream::ReadHold,
}

impl ComponentState {
    /// Whether any message call of this run reaches Home now.
    pub(super) fn may_message(&self) -> std::result::Result<(), V2MessagingError> {
        if self.sealed {
            return Err(V2MessagingError::NoCapability(SEALED_BRIDGE.into()));
        }
        if self.book_closed() {
            return Err(V2MessagingError::Offline("this app is stopping".into()));
        }
        Ok(())
    }

    pub(super) fn begin_messaging(
        &self,
        resource: &str,
        operation: &str,
        body: serde_json::Value,
    ) -> std::result::Result<PendingMessaging, V2MessagingError> {
        self.may_message()?;
        let grant = self
            .grants
            .lock()
            .expect("grant book")
            .live_grant_for(resource, "message")
            .ok_or_else(|| {
                V2MessagingError::NoCapability(format!(
                    "missing message capability for {operation}"
                ))
            })?;
        self.open_messaging(resource, operation, body, grant)
    }

    /// The call with the right that the book calls `grant`.
    pub(super) fn open_messaging(
        &self,
        resource: &str,
        operation: &str,
        body: serde_json::Value,
        grant: String,
    ) -> std::result::Result<PendingMessaging, V2MessagingError> {
        let token = {
            let book = self.grants.lock().expect("grant book");
            book.token_of(&grant).to_owned()
        };
        let line = guest_bus::bridge_envelope_json(
            1,
            guest_bus::invoke_request(guest_bus::InvokeRequest {
                resource: resource.to_string(),
                operation: operation.to_string(),
                body,
                grant: Some(token),
            }),
        )
        .map_err(|_| V2MessagingError::Rejected("could not encode message request".into()))?;
        self.messaging_line(line, Some(grant))
    }

    pub(super) fn messaging_line(
        &self,
        line: String,
        grant: Option<String>,
    ) -> std::result::Result<PendingMessaging, V2MessagingError> {
        if line.len() > V2_BRIDGE_FRAME_MAX {
            return Err(V2MessagingError::PayloadTooLarge(
                "message exceeds the frame size limit".into(),
            ));
        }
        let hold = super::super::bus2_stream::ReadHold::try_reserve(&self.reads, line.len())
            .ok_or_else(|| {
                V2MessagingError::Busy("the host transfer cap is already in use".into())
            })?;
        Ok(PendingMessaging {
            bridge: self.open_bridge(line),
            grant,
            _hold: hold,
        })
    }

    pub(super) fn finish_messaging(
        &self,
        pending: PendingMessaging,
        raw: HostAnswer,
    ) -> std::result::Result<serde_json::Value, V2MessagingError> {
        let spent = matches!(raw.as_ref(), Ok(text) if runtime_spent_use(text));
        let grant = pending.grant.filter(|_| spent);
        let outcome = (|| {
            if self.book_closed() {
                return Err(V2MessagingError::Offline("this app is stopping".into()));
            }
            let raw = match raw {
                Ok(text) => text,
                Err(err) if err == "stopped" => {
                    return Err(V2MessagingError::Offline("this app is stopping".into()));
                }
                Err(err) if err == "timeout" => {
                    return Err(V2MessagingError::Timeout(
                        "messaging operation timed out".into(),
                    ));
                }
                Err(_) => {
                    return Err(V2MessagingError::Unreachable(
                        "messaging service is unavailable".into(),
                    ));
                }
            };
            let envelope: ResponseEnvelope = serde_json::from_str(&raw).map_err(|_| {
                V2MessagingError::Rejected("messaging service returned an invalid reply".into())
            })?;
            match envelope.response {
                RuntimeResponse::ResourceResult { result, .. } => {
                    if result.get("status").and_then(|v| v.as_str()) == Some("ok") {
                        Ok(result
                            .get("data")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null))
                    } else {
                        let code = result
                            .get("code")
                            .and_then(|v| v.as_str())
                            .unwrap_or("rejected");
                        let message = result
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("message request was refused")
                            .to_string();
                        Err(messaging_error_from_code(code, message))
                    }
                }
                RuntimeResponse::Error { code, message } => {
                    Err(messaging_error_from_code(&code, message))
                }
                _ => Err(V2MessagingError::Rejected(
                    "unexpected reply from messaging service".into(),
                )),
            }
        })();
        if let Some(grant) = grant {
            self.grants.lock().expect("grant book").spend(&grant);
        }
        outcome
    }
}

impl ComponentState {
    /// An app attaches only what it may read itself. A reference that names
    /// no WebSpace object is left to the service, which refuses it by name.
    pub(super) fn may_read_attachments(&self, attachments: &[String]) -> bool {
        let grants = self.grants.lock().expect("grant book");
        attachments
            .iter()
            .filter(|uri| elastos_common::localhost::is_webspace_object(uri))
            .all(|uri| grants.live_grant_for(uri, "read").is_some())
    }
}

impl v2_messaging::elastos::messaging::types::Host for ComponentState {}
impl v2_messaging::elastos::messaging::inbox::Host for ComponentState {}
impl v2_messaging::elastos::messaging::inbox::HostWithStore<ComponentState>
    for HasSelf<ComponentState>
{
    async fn send(
        accessor: &wasmtime::component::Accessor<ComponentState, Self>,
        to: String,
        body: String,
        attachments: Vec<String>,
    ) -> std::result::Result<String, V2MessagingError> {
        if let Some(port) = accessor.with(|mut access| access.get().port.clone()) {
            return port.send_message(accessor, to, body, attachments).await;
        }
        let (opened, bucket, pending) = accessor.with(|mut access| {
            let opened = charge_access(&mut access);
            let bucket = access.get().fuel_bucket.clone();
            let pending = access.get().begin_send(&to, &body, &attachments);
            (opened, bucket, pending)
        });
        let _guard = arm_host_wait(opened, &bucket);
        let raw = match &pending {
            Ok((pending, _)) => await_v2_bridge(&pending.bridge, V2_MESSAGING_SEND_DEADLINE).await,
            Err(_) => Err(String::new()),
        };
        accessor.with(|mut access| {
            release_access(&mut access);
            access.get().finish_send(pending?, raw)
        })
    }

    async fn next_event(
        accessor: &wasmtime::component::Accessor<ComponentState, Self>,
    ) -> std::result::Result<V2InboxEvent, V2MessagingError> {
        let (one_wait, finished, port) = accessor.with(|mut access| {
            let state = access.get();
            let one_wait = EventWait::begin(&state.event_wait);
            (one_wait, state.received_loan, state.port.clone())
        });
        let data = match (&one_wait, port) {
            (Some(_), Some(port)) => port.next_message(accessor, finished).await?,
            (one_wait, _) => {
                let (opened, bucket, pending) = accessor.with(|mut access| {
                    let opened = charge_access(&mut access);
                    let state = access.get();
                    let pending = match one_wait {
                        Some(_) => state.begin_next_event(finished),
                        None => Err(V2MessagingError::Busy(ONE_WAIT.into())),
                    };
                    (opened, state.fuel_bucket.clone(), pending)
                });
                let _guard = arm_host_wait(opened, &bucket);
                let raw = match &pending {
                    Ok(pending) => {
                        await_v2_bridge(&pending.bridge, V2_MESSAGING_NEXT_EVENT_DEADLINE).await
                    }
                    Err(_) => Err(String::new()),
                };
                accessor.with(|mut access| {
                    release_access(&mut access);
                    access.get().finish_next_event(pending?, raw)
                })?
            }
        };
        let event = inbox_event(&data)?;
        // The app has it from here on. Its next wait says so to Home.
        let loan = data.get("loan").and_then(|v| v.as_u64());
        accessor.with(|mut access| access.get().received_loan = loan);
        Ok(event)
    }
}

pub(super) const ONE_WAIT: &str = "this app already waits for a message";

/// What the interface allows in one message. A worker looks before it sends
/// the text to Home, and Home looks again.
pub(super) fn check_message(
    body: &str,
    attachments: &[String],
) -> std::result::Result<(), V2MessagingError> {
    let too_large = if body.len() > V2_MESSAGING_BODY_MAX {
        "message body exceeds 32 KiB"
    } else if attachments.len() > V2_MESSAGING_ATTACHMENTS_MAX {
        "too many attachments (maximum 16)"
    } else if attachments
        .iter()
        .any(|item| item.len() > V2_MESSAGING_ATTACHMENT_BYTES_MAX)
    {
        "attachment reference exceeds 512 bytes"
    } else {
        return Ok(());
    };
    Err(V2MessagingError::PayloadTooLarge(too_large.into()))
}

impl ComponentState {
    /// The message has its name before it leaves, so whoever stops waiting for
    /// it can say which one it was.
    pub(super) fn begin_send(
        &self,
        to: &str,
        body: &str,
        attachments: &[String],
    ) -> std::result::Result<(PendingMessaging, String), V2MessagingError> {
        // Home refuses every name that is no verified contact in the same
        // words, an empty one too.
        check_message(body, attachments)?;
        if !self.may_read_attachments(attachments) {
            return Err(V2MessagingError::NoCapability(
                "this app may not read an attachment".into(),
            ));
        }
        let message_id = uuid::Uuid::new_v4().simple().to_string();
        let message = serde_json::json!({
            "message_id": message_id,
            "to": to,
            "body": body,
            "attachments": attachments,
        });
        let pending = self.begin_messaging(MESSAGING_SEND_URI, "send", message)?;
        Ok((pending, message_id))
    }

    pub(super) fn finish_send(
        &self,
        (pending, message_id): (PendingMessaging, String),
        raw: HostAnswer,
    ) -> std::result::Result<String, V2MessagingError> {
        let on_its_way = broke_off_on_its_way(&raw);
        let answer = self.finish_messaging(pending, raw);
        if on_its_way {
            return Err(V2MessagingError::Timeout(message_id));
        }
        answer?
            .get("message_id")
            .and_then(|v| v.as_str())
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .ok_or_else(|| V2MessagingError::Rejected("messaging reply omitted message id".into()))
    }

    pub(super) fn begin_next_event(
        &self,
        finished: Option<u64>,
    ) -> std::result::Result<PendingMessaging, V2MessagingError> {
        let request = match finished {
            Some(loan) => serde_json::json!({ "finished": loan }),
            None => serde_json::json!({}),
        };
        self.begin_messaging(MESSAGING_NEXT_EVENT_URI, "next_event", request)
    }

    /// The wait may outlive the right it began with. A message that comes
    /// after a revoke or the grant's expiry stays in Home.
    pub(super) fn finish_next_event(
        &self,
        pending: PendingMessaging,
        raw: HostAnswer,
    ) -> std::result::Result<serde_json::Value, V2MessagingError> {
        let grant = pending.grant.clone();
        let event = self.finish_messaging(pending, raw)?;
        let book = self.grants.lock().expect("grant book");
        if !grant.is_some_and(|grant| book.holds_unexpired(&grant)) {
            return Err(V2MessagingError::NoCapability("the grant is closed".into()));
        }
        Ok(event)
    }
}

/// The app's one place to wait. Dropping it frees the place, also when the
/// app gives up the wait.
pub(super) struct EventWait(pub(super) Arc<AtomicBool>);

impl EventWait {
    pub(super) fn begin(place: &Arc<AtomicBool>) -> Option<Self> {
        (!place.swap(true, Ordering::AcqRel)).then(|| Self(place.clone()))
    }
}

impl Drop for EventWait {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(super) fn inbox_event(
    data: &serde_json::Value,
) -> std::result::Result<V2InboxEvent, V2MessagingError> {
    match data.get("kind").and_then(|v| v.as_str()) {
        Some("received") => {
            let message_id = data
                .get("message_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let from = data
                .get("from")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let body = data
                .get("body")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let attachments = data
                .get("attachments")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if message_id.is_empty() || from.is_empty() {
                return Err(V2MessagingError::Rejected(
                    "received message is missing required identity fields".into(),
                ));
            }
            Ok(V2InboxEvent::Received((
                message_id,
                from,
                body,
                attachments,
            )))
        }
        Some("delivered") => data
            .get("message_id")
            .and_then(|v| v.as_str())
            .filter(|id| !id.is_empty())
            .map(|id| V2InboxEvent::Delivered(id.to_string()))
            .ok_or_else(|| V2MessagingError::Rejected("delivered event omitted message id".into())),
        Some("read") => data
            .get("message_id")
            .and_then(|v| v.as_str())
            .filter(|id| !id.is_empty())
            .map(|id| V2InboxEvent::Read(id.to_string()))
            .ok_or_else(|| V2MessagingError::Rejected("read event omitted message id".into())),
        _ => Err(V2MessagingError::Rejected(
            "messaging reply carried an unknown inbox event".into(),
        )),
    }
}
