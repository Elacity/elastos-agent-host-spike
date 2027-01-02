//! How direct messages, acceptances and revocations are delivered and received.

use super::*;

impl CollaborationDirectMessageService {
    pub(super) fn should_warn_delivery_failure(&self, now: std::time::Instant) -> bool {
        let mut last = self
            .inner
            .failure_warning
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if last.is_some_and(|last| now.duration_since(last) < std::time::Duration::from_secs(60)) {
            return false;
        }
        *last = Some(now);
        true
    }

    pub(super) async fn deliver(
        &self,
        context: &DirectContext,
        message: &[u8],
        recipient_endpoint_did: &str,
        now: u64,
    ) -> anyhow::Result<DirectDeliveryStatus> {
        let raw: SignedCollaborationMessage =
            serde_json::from_slice(message).context("invalid direct message envelope")?;
        let recipient = crate::did_route_resolver::accepted_message_recipient(
            &context.contact_store,
            &raw.payload.recipient.id,
        )?;
        if recipient.remote_presence_device_did() != recipient_endpoint_did {
            anyhow::bail!("direct message route does not match the recipient Profile");
        }
        let message_hash = collaboration_message_envelope_sha256(message);
        let settled = context.message_store.has_receipt(&message_hash)?;
        let envelope = if settled {
            crate::collaboration_protocol::verify_stored_collaboration_message(
                message,
                &self.inner.network,
                "chat",
            )?
        } else {
            verify_collaboration_message(message, &self.inner.network, "chat", now)?
        };
        let verified = validate_direct_message_authority(
            envelope,
            recipient.conversation_id(),
            &context.profile,
            recipient.remote_profile_did(),
        )?;
        if settled {
            return Ok(DirectDeliveryStatus::ReceiptSettled);
        }
        let about = crate::connection_lines::Sending {
            app: crate::connection_lines::CHAT.to_string(),
            from: context.profile.document().profile_did.clone(),
            to: recipient.remote_profile_did().to_string(),
            message_id: raw.payload.message_id.clone(),
        };
        let call = self.inner.registry.invoke_provider(ProviderInvocation {
            source: "collaboration-direct".to_string(),
            target: DIRECT_MESSAGE_PROVIDER_SCHEME.to_string(),
            op: DIRECT_MESSAGE_PROVIDER_OP.to_string(),
            request: serde_json::to_value(DirectDeliveryRequest {
                op: DIRECT_MESSAGE_PROVIDER_OP.to_string(),
                message: encode(message),
            })?,
            transfer: ProviderTransfer::Json,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Carrier(ProviderCarrierRoute::PeerDid {
                peer_did: recipient_endpoint_did.to_string(),
                timeout_ms: Some(DIRECT_PROVIDER_TIMEOUT_MS),
                reply_wait_ms: Some(DIRECT_PROVIDER_TIMEOUT_MS),
            }),
        });
        let person = recipient.remote_profile_did();
        let response = match crate::connection_lines::sending(
            about,
            crate::sealed::call::meant_for(person, call),
        )
        .await
        {
            Ok(response) => response,
            Err(err) => {
                let issue = if err.to_string().contains("carrier_system_dns_unavailable") {
                    DirectDeliveryIssue::SystemDnsUnavailable
                } else if err
                    .to_string()
                    .contains("Carrier provider answer wait passed")
                {
                    DirectDeliveryIssue::ReceiptWaitPassed
                } else {
                    DirectDeliveryIssue::PeerUnreachable
                };
                let mut issues = self
                    .inner
                    .delivery_issues
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if issues.len() >= MAX_DIRECT_MESSAGES && !issues.contains_key(&message_hash) {
                    issues.pop_first();
                }
                issues.insert(message_hash.clone(), issue);
                drop(issues);
                if self.should_warn_delivery_failure(std::time::Instant::now()) {
                    if err
                        .to_string()
                        .ends_with(crate::carrier::sealed_stream::NOT_SEALING)
                    {
                        tracing::warn!("a message waits: the other Home does not open sealed messages, and this one sends no others");
                    }
                    tracing::warn!(reason = ?issue, "direct delivery is unconfirmed; Home will retry");
                }
                return Ok(DirectDeliveryStatus::Pending);
            }
        };
        let mut response = response;
        if let Some(object) = response.as_object_mut() {
            object.remove("_runtime_transfer");
        }
        let response: DirectDeliveryResponse =
            serde_json::from_value(response).context("invalid direct message provider response")?;
        if response.status != "ok" {
            anyhow::bail!("direct message provider rejected delivery");
        }
        if response.receipt.is_empty() || response.receipt.len() > MAX_DIRECT_WIRE_BASE64_BYTES {
            anyhow::bail!("direct message provider receipt has an invalid byte length");
        }
        let receipt_bytes = decode(&response.receipt, "direct message receipt")?;
        let receipt =
            crate::collaboration_protocol::verify_stored_collaboration_acceptance_receipt(
                &receipt_bytes,
                &verified,
            )?;
        if receipt.accepting_endpoint_did() != recipient_endpoint_did {
            anyhow::bail!("direct message receipt came from another endpoint");
        }
        self.inner
            .delivery_issues
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&message_hash);
        // A receipt dated in this Home's future says the other clock is ahead,
        // not that the message failed. It does not count yet: the message stays
        // unconfirmed, and a retry gets the same receipt again.
        if verify_collaboration_acceptance_receipt(&receipt_bytes, &verified, answer_clock(now))
            .is_err()
        {
            return Ok(DirectDeliveryStatus::Pending);
        }
        context
            .message_store
            .persist_receipt(&message_hash, &receipt_bytes, now)?;
        // Best effort: the next pass sees the receipt and ends the order too.
        if let Ok(content) = DirectMessageContent::of(&raw.payload) {
            let _ = context.message_store.note_arrived(&content.request_id);
        }
        Ok(DirectDeliveryStatus::ReceiptSettled)
    }

    /// Delivers one signed revocation to the pair's selected endpoint and verifies the
    /// acknowledgement. The caller owns durability; this is one attempt.
    pub(crate) async fn deliver_contact_revocation(
        &self,
        envelope_bytes: &[u8],
        recipient_endpoint_did: &str,
        now: u64,
    ) -> anyhow::Result<()> {
        let verified = crate::collaboration_discovery::verify_collaboration_contact_revocation(
            envelope_bytes,
            &self.inner.network,
            now,
        )?;
        let about = crate::connection_lines::Sending {
            app: String::new(),
            from: verified.revoking_profile_did().to_string(),
            to: verified.revoked_profile_did().to_string(),
            message_id: String::new(),
        };
        let call = self.inner.registry.invoke_provider(ProviderInvocation {
            source: "collaboration-direct".to_string(),
            target: DIRECT_MESSAGE_PROVIDER_SCHEME.to_string(),
            op: DIRECT_REVOCATION_PROVIDER_OP.to_string(),
            request: serde_json::to_value(DirectDeliveryRequest {
                op: DIRECT_REVOCATION_PROVIDER_OP.to_string(),
                message: encode(envelope_bytes),
            })?,
            transfer: ProviderTransfer::Json,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Carrier(ProviderCarrierRoute::PeerDid {
                peer_did: recipient_endpoint_did.to_string(),
                timeout_ms: Some(DIRECT_PROVIDER_TIMEOUT_MS),
                reply_wait_ms: Some(DIRECT_PROVIDER_TIMEOUT_MS),
            }),
        });
        let person = &verified.message().envelope().payload.recipient.id;
        let response =
            crate::connection_lines::sending(about, crate::sealed::call::meant_for(person, call))
                .await
                .map_err(|err| anyhow::anyhow!("contact revocation delivery failed: {err}"))?;
        let mut response = response;
        if let Some(object) = response.as_object_mut() {
            object.remove("_runtime_transfer");
        }
        let response: DirectDeliveryResponse = serde_json::from_value(response)
            .context("invalid contact revocation delivery response")?;
        if response.status != "ok" {
            anyhow::bail!("contact revocation delivery returned an error");
        }
        if response.receipt.is_empty() || response.receipt.len() > MAX_DIRECT_WIRE_BASE64_BYTES {
            anyhow::bail!("contact revocation receipt has an invalid byte length");
        }
        let receipt = decode(&response.receipt, "contact revocation receipt")?;
        let receipt = verify_collaboration_acceptance_receipt(
            &receipt,
            verified.message(),
            answer_clock(now),
        )?;
        if receipt.accepting_endpoint_did() != recipient_endpoint_did {
            anyhow::bail!("contact revocation receipt came from another endpoint");
        }
        Ok(())
    }

    /// Hands one acceptance to the computer of the person who asked. This is
    /// one attempt; the caller tries again until that Home confirms.
    pub(crate) async fn deliver_contact_acceptance(
        &self,
        acceptance: &crate::collaboration_contact_store::ProfileContactAcceptance,
    ) -> anyhow::Result<()> {
        let response = self
            .inner
            .registry
            .invoke_provider(ProviderInvocation {
                source: DIRECT_MESSAGE_PROVIDER_SCHEME.to_string(),
                target: DIRECT_MESSAGE_PROVIDER_SCHEME.to_string(),
                op: DIRECT_ACCEPTANCE_PROVIDER_OP.to_string(),
                request: serde_json::to_value(DirectAcceptanceRequest {
                    op: DIRECT_ACCEPTANCE_PROVIDER_OP.to_string(),
                    receipt: encode(&acceptance.receipt),
                    recipient_profile: encode(&acceptance.recipient_profile),
                })?,
                transfer: ProviderTransfer::Json,
                range: None,
                progress: None,
                transport: ProviderInvocationTransport::Carrier(ProviderCarrierRoute::PeerDid {
                    peer_did: acceptance.recipient_endpoint_did.clone(),
                    timeout_ms: Some(DIRECT_PROVIDER_TIMEOUT_MS),
                    reply_wait_ms: Some(DIRECT_PROVIDER_TIMEOUT_MS),
                }),
            })
            .await
            .context("contact acceptance delivery failed")?;
        anyhow::ensure!(
            response.get("status").and_then(serde_json::Value::as_str) == Some("ok"),
            "contact acceptance was not confirmed"
        );
        Ok(())
    }

    /// The asking side of an acceptance. The contact store takes it only for a
    /// request this person sent, and only signed by a computer that the asked
    /// Profile names, so it does not matter who carried it. One already held
    /// is confirmed again.
    pub(super) fn receive_contact_acceptance(
        &self,
        request: serde_json::Value,
        now: u64,
    ) -> anyhow::Result<()> {
        let request: DirectAcceptanceRequest = serde_json::from_value(request)?;
        anyhow::ensure!(
            request.receipt.len().max(request.recipient_profile.len())
                <= MAX_DIRECT_WIRE_BASE64_BYTES,
            "contact acceptance is too large"
        );
        let receipt = decode(&request.receipt, "contact acceptance")?;
        let recipient_profile = decode(&request.recipient_profile, "contact acceptance Profile")?;
        let answer = serde_json::from_slice::<
            crate::collaboration_discovery::SignedCollaborationContactDecisionReceipt,
        >(&receipt)?
        .payload;
        anyhow::ensure!(
            answer.decision
                == crate::collaboration_discovery::CollaborationContactDecision::Accepted,
            "contact acceptance is another answer"
        );
        self.context(&answer.requester_profile_did, now)?
            .contact_store
            .record_profile_contact_decision(&receipt, &recipient_profile, now)?;
        Ok(())
    }

    /// The recipient side of a revocation: applied by the pair's contact
    /// store, answered with the standard acceptance receipt. Idempotent — an
    /// already-removed pair acknowledges again rather than refusing, so the
    /// sender's durable retry settles.
    pub(super) fn receive_contact_revocation(
        &self,
        message: &[u8],
        source_endpoint_did: &str,
        now: u64,
    ) -> anyhow::Result<Vec<u8>> {
        let raw: SignedCollaborationMessage =
            serde_json::from_slice(message).context("invalid contact revocation envelope")?;
        let recipient = &raw.payload.recipient;
        if recipient.kind != CollaborationRecipientKind::Profile {
            anyhow::bail!("contact revocation recipient must be a Profile");
        }
        let contexts = self
            .inner
            .contexts
            .lock()
            .map_err(|_| anyhow::anyhow!("direct message context lock is poisoned"))?;
        let context = contexts
            .values()
            .find(|context| context.message_store.local_profile_did() == recipient.id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("contact revocation recipient is not registered"))?;
        drop(contexts);
        self.revalidate_context(&context, now)?;
        let verified = crate::collaboration_discovery::verify_collaboration_contact_revocation(
            message,
            &self.inner.network,
            now,
        )?;
        let written = context.contact_store.apply_remote_contact_revocation(
            message,
            source_endpoint_did,
            now,
        )?;
        // A retry can be the first durable confirmation after a rename.
        // End sessions only if the removal still stands on a replay.
        #[cfg(unix)]
        if written == crate::collaboration_contact_store::ContactStoreWrite::Recorded
            || context
                .contact_store
                .contact_removed_at(verified.revoking_profile_did())?
                .is_some()
        {
            self.contact_removed(&recipient.id, verified.revoking_profile_did());
        }
        #[cfg(not(unix))]
        let _ = written;
        let receipt = receipt_for(&self.inner.signing_key, verified.message(), now)?;
        Ok(receipt)
    }

    pub(super) fn receive(
        &self,
        message: &[u8],
        source_endpoint_did: &str,
        now: u64,
    ) -> anyhow::Result<Vec<u8>> {
        let raw: SignedCollaborationMessage =
            serde_json::from_slice(message).context("invalid direct message envelope")?;
        let recipient = &raw.payload.recipient;
        if recipient.kind != CollaborationRecipientKind::Profile {
            anyhow::bail!("direct message recipient must be a Profile");
        }
        let contexts = self
            .inner
            .contexts
            .lock()
            .map_err(|_| anyhow::anyhow!("direct message context lock is poisoned"))?;
        let context = contexts
            .values()
            .find(|context| context.message_store.local_profile_did() == recipient.id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("direct message recipient is not registered"))?;
        drop(contexts);
        self.revalidate_context(&context, now)?;
        let contact = context
            .contact_store
            .snapshot()?
            .contacts()
            .iter()
            .find(|contact| {
                contact.conversation_id() == raw.payload.conversation_id
                    && contact.remote_profile_did() == raw.payload.sender_profile_did
            })
            .cloned()
            .ok_or_else(|| {
                anyhow::anyhow!("direct message sender is not an accepted current contact endpoint")
            })?;
        let sender_profile = context
            .contact_store
            .accepted_profile(contact.remote_profile_did())?
            .ok_or_else(|| anyhow::anyhow!("direct message sender Profile is unavailable"))?;
        if sender_profile.sole_endpoint_did()? != source_endpoint_did {
            anyhow::bail!("direct message did not arrive from the accepted Profile endpoint");
        }
        let verified = verify_direct_message(
            message,
            &self.inner.network,
            contact.conversation_id(),
            &sender_profile,
            &context.profile,
            now,
        )?;
        let store = &context.message_store;
        if let Some(receipt) = store.receipt(verified.envelope_sha256())? {
            store.confirm()?;
            return Ok(receipt);
        }
        let content = DirectMessageContent::of(&verified.envelope().payload)?;
        self.heard_from(contact.conversation_id());
        let (payload, conversation) = (&verified.envelope().payload, contact.conversation_id());
        if !store.has_message_of(payload, &content)? {
            content.require_text_or_file()?;
            store.check_files_are_here(conversation, &content.files)?;
            if store.persist_message(message, true, now)? {
                self.tell_the_person(&context, &contact, &content, false, now);
                // The receipt comes last: a message without one is told once more.
                let receipt = receipt_for(&self.inner.signing_key, &verified, now)?;
                store.persist_receipt(verified.envelope_sha256(), &receipt, now)?;
                return Ok(receipt);
            }
            // Another envelope brought the same words in this very moment. Perhaps
            // it has not told the person yet, and this one gets a receipt too.
        }
        // Home stopped before it told the person, so nobody knows that it is new.
        if let Some(envelope) = store.taken_in_halfway(payload, &content)? {
            self.tell_the_person(&context, &contact, &content, true, now);
            let halfway = store.verify_stored_message(&envelope)?;
            // It was taken in while it was valid, however late its receipt is.
            let taken = &halfway.envelope().payload;
            let at = now.clamp(taken.created_at, taken.expires_at);
            let receipt = receipt_for(&self.inner.signing_key, &halfway, at)?;
            store.persist_receipt(halfway.envelope_sha256(), &receipt, now)?;
            if halfway.envelope_sha256() == verified.envelope_sha256() {
                return Ok(receipt);
            }
        }
        receipt_for(&self.inner.signing_key, &verified, now)
    }

    /// The person is told a verified message arrived. Best effort by design: the
    /// message is durably persisted, and a replay returns the receipt before this
    /// point, so a failed notification write never rejects the sender or
    /// re-notifies. One that comes `again`, since Home stopped before the receipt, is
    /// not new when the person has read it. The name is the signed contact presentation
    /// this receive just verified against.
    fn tell_the_person(
        &self,
        context: &DirectContext,
        contact: &crate::collaboration_contact_store::CollaborationAcceptedContact,
        content: &DirectMessageContent,
        again: bool,
        now: u64,
    ) {
        let (conversation, id) = (contact.conversation_id(), &content.request_id);
        let said = super::notes::mark_of(content);
        let store = &context.message_store;
        let is_new = store.note_unread(conversation, id, &said, again);
        if matches!(is_new, Ok(false)) {
            return;
        }
        let _ = crate::notifications::upsert_direct_message_notification(
            context.contact_store.data_root(),
            context.contact_store.local_profile_did(),
            contact.conversation_id(),
            contact.remote_display_name(),
            now,
        );
    }
}
