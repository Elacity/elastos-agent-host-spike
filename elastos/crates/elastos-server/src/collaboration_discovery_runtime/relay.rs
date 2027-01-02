//! The relay that holds advertisements and contact requests for others.

use super::*;

impl CollaborationDiscoveryRelayProvider {
    pub(super) fn new(profile: VerifiedCollaborationNetworkProfile) -> Self {
        let mut epoch = [0u8; 16];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut epoch);
        Self {
            profile,
            epoch: hex::encode(epoch),
            letters: letterbox::Letterbox::default(),
            state: Mutex::new(DiscoveryRelayState {
                advertisements: HashMap::new(),
                requests: HashMap::new(),
                request_mailboxes: HashMap::new(),
                profile_requests: HashMap::new(),
                profile_request_mailboxes: HashMap::new(),
                profile_decision_mailboxes: HashMap::new(),
                profile_request_sent_at: HashMap::new(),
                decision_mailboxes: HashMap::new(),
            }),
        }
    }

    pub(super) fn prune(&self, now: u64, state: &mut DiscoveryRelayState) {
        state.advertisements.retain(|_, advertisement| {
            advertisement
                .verified
                .message()
                .envelope()
                .payload
                .expires_at
                > now
        });
        state.requests.retain(|request_hash, request| {
            let keep = request.verified.message().envelope().payload.expires_at > now;
            if !keep {
                for mailbox in state.request_mailboxes.values_mut() {
                    mailbox.retain(|candidate| candidate != request_hash);
                }
                for mailbox in state.decision_mailboxes.values_mut() {
                    mailbox.retain(|receipt| receipt.request_hash != *request_hash);
                }
            }
            keep
        });
        for mailbox in state.request_mailboxes.values_mut() {
            mailbox.retain(|request_hash| state.requests.contains_key(request_hash));
            if mailbox.len() > MAX_DISCOVERY_REQUESTS_PER_RECIPIENT {
                mailbox.drain(0..mailbox.len() - MAX_DISCOVERY_REQUESTS_PER_RECIPIENT);
            }
        }
        for mailbox in state.decision_mailboxes.values_mut() {
            mailbox.retain(|receipt| {
                state
                    .requests
                    .get(&receipt.request_hash)
                    .is_some_and(|request| {
                        request
                            .verified
                            .message()
                            .envelope()
                            .payload
                            .expires_at
                            .saturating_add(MAX_COLLABORATION_CLOCK_SKEW_SECS)
                            > now
                    })
            });
            if mailbox.len() > MAX_DISCOVERY_RECEIPTS_PER_RECIPIENT {
                mailbox.drain(0..mailbox.len() - MAX_DISCOVERY_RECEIPTS_PER_RECIPIENT);
            }
        }
        state
            .request_mailboxes
            .retain(|_, mailbox| !mailbox.is_empty());
        state
            .decision_mailboxes
            .retain(|_, mailbox| !mailbox.is_empty());
        // Requests by DID expire on their own lifetime; decision entries carry
        // their own expiry and never depend on the request still being here.
        state
            .profile_requests
            .retain(|_, request| request.verified.message().envelope().payload.expires_at > now);
        for mailbox in state.profile_request_mailboxes.values_mut() {
            mailbox.retain(|request_hash| state.profile_requests.contains_key(request_hash));
        }
        state
            .profile_request_mailboxes
            .retain(|_, mailbox| !mailbox.is_empty());
        for mailbox in state.profile_decision_mailboxes.values_mut() {
            mailbox.retain(|decision| {
                decision
                    .expires_at
                    .saturating_add(MAX_COLLABORATION_CLOCK_SKEW_SECS)
                    > now
            });
        }
        state
            .profile_decision_mailboxes
            .retain(|_, mailbox| !mailbox.is_empty());
        state.profile_request_sent_at.retain(|_, sent_at| {
            sent_at.saturating_add(PROFILE_REQUEST_DEVICE_INTERVAL_SECS) > now
        });
    }
}

pub(super) fn relay_error(err: impl std::fmt::Display) -> ProviderError {
    ProviderError::Provider(err.to_string())
}

impl CollaborationDiscoveryRelayProvider {
    /// An accepted Profile-contact operation, naming this relay's epoch.
    pub(super) fn accepted(&self) -> serde_json::Value {
        serde_json::to_value(DiscoveryProviderProfileAcceptedResponse {
            status: "ok".to_string(),
            data: DiscoveryProviderProfileAcceptedData {
                relay_epoch: self.epoch.clone(),
            },
        })
        .expect("Profile contact relay answer is serializable")
    }

    /// Keeps a letter of the Home that calls, or hands a Profile's letters to
    /// a device it authorizes. This node can open none of them.
    pub(super) fn answer_about_letters(
        &self,
        op: &str,
        request: &serde_json::Value,
        now: u64,
    ) -> Result<serde_json::Value, ProviderError> {
        let source_endpoint_did = relay_source_endpoint(request)?;
        if op == letterbox::LEAVE {
            let letter = parse_discovery_provider_request(request, "letter")?;
            self.letters
                .leave(&source_endpoint_did, letter, now)
                .map_err(relay_error)?;
            return Ok(self.accepted());
        }
        let request: letterbox::TakeLetters =
            parse_discovery_provider_request(request, "question for letters")?;
        let poll = decode_bytes(&request.poll, "question for letters").map_err(relay_error)?;
        let verified = verify_collaboration_profile_mailbox_poll(&poll, &self.profile, now)
            .map_err(relay_error)?;
        require_signing_endpoint(&source_endpoint_did, verified.polling_endpoint_did())?;
        let letters = self
            .letters
            .take(verified.profile_did(), &request.done, now);
        serde_json::to_value(letterbox::TakenLetters {
            status: "ok".to_string(),
            letters,
            relay_epoch: self.epoch.clone(),
        })
        .map_err(relay_error)
    }

    /// Admits one request addressed by Profile DID into the recipient's
    /// Profile mailbox. Only the signing device may submit it; a replay is
    /// accepted; a newer request from the same sender to the same recipient
    /// replaces the older one.
    pub(super) fn send_profile_contact_request(
        &self,
        state: &mut DiscoveryRelayState,
        request: &serde_json::Value,
        now: u64,
    ) -> Result<serde_json::Value, ProviderError> {
        let source_endpoint_did = relay_source_endpoint(request)?;
        let request: DiscoveryProviderContactRequest =
            parse_discovery_provider_request(request, "Profile contact request submission")?;
        let envelope_bytes =
            decode_bytes(&request.request, "Profile contact request").map_err(relay_error)?;
        let verified =
            verify_collaboration_profile_contact_request(&envelope_bytes, &self.profile, now)
                .map_err(relay_error)?;
        let signer_did = verified.message().envelope().signer_did.clone();
        require_signing_endpoint(&source_endpoint_did, &signer_did)?;
        let request_hash = verified.message().envelope_sha256().to_string();
        let sender = verified.requester_profile_did().to_string();
        let recipient = verified.recipient_profile_did().to_string();
        if state.profile_requests.contains_key(&request_hash) {
            return Ok(self.accepted());
        }
        // Already answered: the decision entry stands in for the request.
        if state
            .profile_decision_mailboxes
            .get(&sender)
            .is_some_and(|mailbox| {
                mailbox
                    .iter()
                    .any(|entry| entry.request_hash == request_hash)
            })
        {
            return Ok(self.accepted());
        }
        if state
            .profile_request_sent_at
            .get(&signer_did)
            .is_some_and(|sent_at| {
                now < sent_at.saturating_add(PROFILE_REQUEST_DEVICE_INTERVAL_SECS)
            })
        {
            return Err(relay_error(say!(
                "server.profile_contact_request_rate_limit_reached"
            )));
        }
        let replaced: HashSet<String> = state
            .profile_requests
            .iter()
            .filter(|(_, stored)| {
                stored.verified.requester_profile_did() == sender
                    && stored.verified.recipient_profile_did() == recipient
            })
            .map(|(hash, _)| hash.clone())
            .collect();
        let remaining = state
            .profile_requests
            .iter()
            .filter(|(hash, _)| !replaced.contains(*hash));
        let (mut same_sender, mut same_device, mut total, mut same_recipient) = (0, 0, 0, 0);
        for (_, stored) in remaining {
            total += 1;
            same_sender += usize::from(stored.verified.requester_profile_did() == sender);
            same_device +=
                usize::from(stored.verified.message().envelope().signer_did == signer_did);
            same_recipient += usize::from(stored.verified.recipient_profile_did() == recipient);
        }
        if same_sender >= MAX_PROFILE_REQUESTS_PER_SENDER
            || same_device >= MAX_PROFILE_REQUESTS_PER_DEVICE
        {
            return Err(relay_error(say!(
                "server.profile_contact_request_limit_reached_for"
            )));
        }
        if same_recipient >= MAX_PROFILE_REQUESTS_PER_RECIPIENT {
            return Err(relay_error(say!("server.profile_contact_mailbox_is_full")));
        }
        if total >= MAX_PROFILE_TOTAL_REQUESTS {
            return Err(relay_error(say!(
                "server.profile_contact_relay_capacity_is_full"
            )));
        }
        state
            .profile_requests
            .retain(|hash, _| !replaced.contains(hash));
        let mailbox = state
            .profile_request_mailboxes
            .entry(recipient)
            .or_default();
        mailbox.retain(|hash| !replaced.contains(hash));
        mailbox.push(request_hash.clone());
        state.profile_requests.insert(
            request_hash,
            RelayProfileContactRequest {
                envelope_bytes,
                verified,
            },
        );
        state.profile_request_sent_at.insert(signer_did, now);
        Ok(self.accepted())
    }

    /// Returns the polling Profile's requests or decision entries. The poll
    /// carries the signed Profile that proves the polling device belongs to
    /// it, and only that device may send the poll.
    pub(super) fn poll_profile_mailbox(
        &self,
        state: &DiscoveryRelayState,
        request: &serde_json::Value,
        now: u64,
    ) -> Result<serde_json::Value, ProviderError> {
        let source_endpoint_did = relay_source_endpoint(request)?;
        let request: DiscoveryProviderMailboxPollRequest =
            parse_discovery_provider_request(request, "Profile contact mailbox poll")?;
        let envelope_bytes =
            decode_bytes(&request.poll, "Profile contact mailbox poll").map_err(relay_error)?;
        let verified =
            verify_collaboration_profile_mailbox_poll(&envelope_bytes, &self.profile, now)
                .map_err(relay_error)?;
        require_signing_endpoint(&source_endpoint_did, verified.polling_endpoint_did())?;
        let profile_did = verified.profile_did();
        let mut data = DiscoveryProviderProfileMailboxData {
            relay_epoch: self.epoch.clone(),
            ..DiscoveryProviderProfileMailboxData::default()
        };
        match verified.mailbox_kind() {
            CollaborationDiscoveryMailboxKind::Requests => {
                if let Some(mailbox) = state.profile_request_mailboxes.get(profile_did) {
                    data.requests = mailbox
                        .iter()
                        .filter_map(|hash| state.profile_requests.get(hash))
                        .map(|stored| encode_bytes(&stored.envelope_bytes))
                        .collect();
                }
            }
            CollaborationDiscoveryMailboxKind::Decisions => {
                if let Some(mailbox) = state.profile_decision_mailboxes.get(profile_did) {
                    data.decisions = mailbox
                        .iter()
                        .map(|entry| DiscoveryProviderProfileDecisionEntry {
                            receipt: encode_bytes(&entry.receipt_bytes),
                            recipient_profile: encode_bytes(&entry.recipient_profile_bytes),
                        })
                        .collect();
                }
            }
        }
        Ok(
            serde_json::to_value(DiscoveryProviderProfileMailboxResponse {
                status: "ok".to_string(),
                data,
            })
            .expect("Profile contact mailbox response is serializable"),
        )
    }

    /// Records a decision on a request by DID as a self-contained entry for
    /// the requester, and drops the request at once so a decided request no
    /// longer counts against anyone. The submission carries the request, so
    /// it verifies even after a relay restart lost it.
    pub(super) fn submit_profile_contact_decision(
        &self,
        state: &mut DiscoveryRelayState,
        request: &serde_json::Value,
        now: u64,
    ) -> Result<serde_json::Value, ProviderError> {
        let source_endpoint_did = relay_source_endpoint(request)?;
        let request: DiscoveryProviderProfileDecisionRequest =
            parse_discovery_provider_request(request, "Profile contact decision submission")?;
        let request_bytes =
            decode_bytes(&request.request, "Profile contact request").map_err(relay_error)?;
        let receipt_bytes =
            decode_bytes(&request.receipt, "contact decision receipt").map_err(relay_error)?;
        let profile_bytes = decode_bytes(&request.recipient_profile, "contact decision Profile")
            .map_err(relay_error)?;
        if receipt_bytes.len() > MAX_COLLABORATION_CONTACT_DECISION_RECEIPT_BYTES
            || profile_bytes.len() > MAX_RELAY_SIGNED_PROFILE_BYTES
        {
            return Err(relay_error(
                "Profile contact decision exceeds the protocol byte limit",
            ));
        }
        let contact_request =
            verify_collaboration_profile_contact_request(&request_bytes, &self.profile, now)
                .map_err(relay_error)?;
        let signed_profile: crate::collaboration_profile_authority::SignedCollaborationProfileDocument =
            serde_json::from_slice(&profile_bytes).map_err(relay_error)?;
        if serde_json::to_vec(&signed_profile).map_err(relay_error)? != profile_bytes {
            return Err(relay_error(
                "contact decision Profile is not canonical JSON",
            ));
        }
        let recipient_profile =
            crate::collaboration_profile_authority::verify_signed_profile_document(&signed_profile)
                .map_err(relay_error)?;
        let receipt = verify_collaboration_profile_contact_decision_receipt(
            &receipt_bytes,
            &contact_request,
            &recipient_profile,
            now,
        )
        .map_err(relay_error)?;
        require_signing_endpoint(&source_endpoint_did, &receipt.envelope().signer_did)?;
        let request_hash = contact_request.message().envelope_sha256().to_string();
        let requester = contact_request.requester_profile_did().to_string();
        let existing = state
            .profile_decision_mailboxes
            .get(&requester)
            .and_then(|mailbox| {
                mailbox
                    .iter()
                    .find(|entry| entry.request_hash == request_hash)
            });
        match existing {
            Some(entry) if entry.receipt_bytes != receipt_bytes => {
                return Err(relay_error(
                    "contact request already has a different terminal decision",
                ));
            }
            Some(_) => {}
            None => {
                if state
                    .profile_decision_mailboxes
                    .get(&requester)
                    .map_or(0, Vec::len)
                    >= MAX_PROFILE_DECISIONS_PER_REQUESTER
                {
                    return Err(relay_error(say!(
                        "server.profile_contact_decision_mailbox_is_full"
                    )));
                }
                if state
                    .profile_decision_mailboxes
                    .values()
                    .map(Vec::len)
                    .sum::<usize>()
                    >= MAX_PROFILE_TOTAL_DECISIONS
                {
                    return Err(relay_error(say!(
                        "server.profile_contact_relay_capacity_is_full"
                    )));
                }
                state
                    .profile_decision_mailboxes
                    .entry(requester)
                    .or_default()
                    .push(RelayProfileDecision {
                        request_hash: request_hash.clone(),
                        receipt_bytes,
                        recipient_profile_bytes: profile_bytes,
                        expires_at: contact_request.message().envelope().payload.expires_at,
                    });
            }
        }
        state.profile_requests.remove(&request_hash);
        if let Some(mailbox) = state
            .profile_request_mailboxes
            .get_mut(contact_request.recipient_profile_did())
        {
            mailbox.retain(|hash| *hash != request_hash);
        }
        state
            .profile_request_mailboxes
            .retain(|_, mailbox| !mailbox.is_empty());
        Ok(self.accepted())
    }
}

pub(super) fn total_request_mailbox_entries(state: &DiscoveryRelayState) -> usize {
    state.request_mailboxes.values().map(Vec::len).sum()
}

pub(super) fn total_decision_mailbox_entries(state: &DiscoveryRelayState) -> usize {
    state.decision_mailboxes.values().map(Vec::len).sum()
}

pub(super) fn parse_discovery_provider_request<T: serde::de::DeserializeOwned>(
    request: &serde_json::Value,
    label: &str,
) -> Result<T, ProviderError> {
    let mut sanitized = request.clone();
    let object = sanitized.as_object_mut().ok_or_else(|| {
        ProviderError::Provider(format!(
            "invalid {label}: provider request must be an object"
        ))
    })?;
    object.remove("_runtime_invocation");
    serde_json::from_value(sanitized)
        .map_err(|err| ProviderError::Provider(format!("invalid {label}: {err}")))
}

/// The Carrier endpoint the provider plane authenticated for this call. Read
/// before `parse_discovery_provider_request` drops the Runtime metadata.
pub(super) fn relay_source_endpoint(request: &serde_json::Value) -> Result<String, ProviderError> {
    crate::collaboration_protocol::authenticated_carrier_source_endpoint(
        request
            .get("_runtime_invocation")
            .and_then(|runtime| runtime.get("carrier")),
    )
    .map_err(|err| ProviderError::Provider(err.to_string()))
}

/// Refuses a listing or request sent by any endpoint other than the device
/// that signed it, so a replay from another Home spends nobody's limit.
pub(super) fn require_signing_endpoint(
    source_endpoint_did: &str,
    signer_did: &str,
) -> Result<(), ProviderError> {
    if source_endpoint_did != signer_did {
        return Err(ProviderError::Provider(
            "discovery relay accepts only the signing device's own submissions".to_string(),
        ));
    }
    Ok(())
}

/// Stores or renews one listing within the total and per-device limits. A
/// renewal of a stored Profile never counts against its own limit.
pub(super) fn store_relay_advertisement(
    state: &mut DiscoveryRelayState,
    advertisement: CachedAdvertisement,
    source_endpoint_did: &str,
) -> Result<(), ProviderError> {
    let signer_did = advertisement
        .verified
        .message()
        .envelope()
        .signer_did
        .clone();
    require_signing_endpoint(source_endpoint_did, &signer_did)?;
    let profile_did = advertisement.verified.profile_did().to_string();
    if !state.advertisements.contains_key(&profile_did)
        && state.advertisements.len() >= MAX_DISCOVERY_TOTAL_ADVERTISEMENTS
    {
        return Err(ProviderError::Provider(
            "discovery relay advertisement capacity is full".to_string(),
        ));
    }
    let same_device = state
        .advertisements
        .iter()
        .filter(|(stored_profile_did, stored)| {
            **stored_profile_did != profile_did
                && stored.verified.message().envelope().signer_did == signer_did
        })
        .count();
    if same_device >= MAX_DISCOVERY_ADVERTISEMENTS_PER_DEVICE {
        return Err(ProviderError::Provider(
            "discovery relay listing limit reached for this Home".to_string(),
        ));
    }
    merge_profile_scoped_advertisement(&mut state.advertisements, advertisement)
        .map_err(|err| ProviderError::Provider(err.to_string()))
}

#[async_trait::async_trait]
impl Provider for CollaborationDiscoveryRelayProvider {
    async fn handle(
        &self,
        _request: elastos_runtime::provider::ResourceRequest,
    ) -> Result<elastos_runtime::provider::ResourceResponse, ProviderError> {
        Err(ProviderError::Provider(
            "collaboration discovery relay does not expose resource routes".to_string(),
        ))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec![COLLABORATION_DISCOVERY_PROVIDER_SCHEME]
    }

    fn name(&self) -> &'static str {
        "collaboration-discovery-relay"
    }

    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        let op = request
            .get("op")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        let now = current_timestamp();
        if letterbox::is_about_letters(op) {
            return self.answer_about_letters(op, request, now);
        }
        let mut state = self.state.lock().map_err(|_| {
            ProviderError::Provider("discovery relay state lock is poisoned".to_string())
        })?;
        self.prune(now, &mut state);
        match op {
            "advertise" => {
                let source_endpoint_did = relay_source_endpoint(request)?;
                let request: DiscoveryProviderAdvertisementRequest =
                    parse_discovery_provider_request(request, "discovery advertise request")?;
                let envelope_bytes =
                    decode_bytes(&request.advertisement, "discovery advertisement")
                        .map_err(|err| ProviderError::Provider(err.to_string()))?;
                let verified = verify_collaboration_discovery_advertisement(
                    &envelope_bytes,
                    &self.profile,
                    now,
                )
                .map_err(|err| ProviderError::Provider(err.to_string()))?;
                store_relay_advertisement(
                    &mut state,
                    CachedAdvertisement {
                        envelope_bytes,
                        verified,
                    },
                    &source_endpoint_did,
                )?;
                Ok(serde_json::json!({"status":"ok","data":{}}))
            }
            "query" => {
                let source_endpoint_did = relay_source_endpoint(request)?;
                let request: DiscoveryProviderQueryRequest =
                    parse_discovery_provider_request(request, "discovery query request")?;
                let envelope_bytes =
                    decode_bytes(&request.advertisement, "discovery advertisement")
                        .map_err(|err| ProviderError::Provider(err.to_string()))?;
                let verified = verify_collaboration_discovery_advertisement(
                    &envelope_bytes,
                    &self.profile,
                    now,
                )
                .map_err(|err| ProviderError::Provider(err.to_string()))?;
                let caller_profile_did = verified.profile_did().to_string();
                store_relay_advertisement(
                    &mut state,
                    CachedAdvertisement {
                        envelope_bytes,
                        verified,
                    },
                    &source_endpoint_did,
                )?;
                let mut advertisements = state
                    .advertisements
                    .values()
                    .filter(|advertisement| {
                        advertisement.verified.profile_did() != caller_profile_did
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                advertisements.sort_by(compare_cached_advertisements);
                let advertisements = advertisements
                    .into_iter()
                    .rev()
                    .take(MAX_DISCOVERY_QUERY_RESULTS)
                    .map(|advertisement| encode_bytes(&advertisement.envelope_bytes))
                    .collect();
                Ok(
                    serde_json::to_value(DiscoveryProviderAdvertisementResponse {
                        status: "ok".to_string(),
                        data: DiscoveryProviderAdvertisementData { advertisements },
                    })
                    .expect("discovery query response is serializable"),
                )
            }
            "withdraw" => {
                let request: DiscoveryProviderWithdrawalRequest =
                    parse_discovery_provider_request(request, "discovery withdrawal request")?;
                let envelope_bytes = decode_bytes(&request.withdrawal, "discovery withdrawal")
                    .map_err(|err| ProviderError::Provider(err.to_string()))?;
                let withdrawal_sender = sender_profile_did_from_message(&envelope_bytes)
                    .map_err(|err| ProviderError::Provider(err.to_string()))?;
                let advertisement_hash =
                    advertisement_hash_from_discovery_withdrawal(&envelope_bytes)
                        .map_err(|err| ProviderError::Provider(err.to_string()))?;
                let current = state
                    .advertisements
                    .values()
                    .find(|advertisement| {
                        advertisement.verified.message().envelope_sha256() == advertisement_hash
                    })
                    .cloned()
                    .ok_or_else(|| {
                        ProviderError::Provider(
                            "discovery withdrawal advertisement is not active".to_string(),
                        )
                    })?;
                if current
                    .verified
                    .message()
                    .envelope()
                    .payload
                    .sender_profile_did
                    != withdrawal_sender
                {
                    return Err(ProviderError::Provider(
                        "discovery withdrawal advertisement signer does not match the active advertisement"
                            .to_string(),
                    ));
                }
                verify_collaboration_discovery_withdrawal(
                    &envelope_bytes,
                    &self.profile,
                    &current.verified,
                    now,
                )
                .map_err(|err| ProviderError::Provider(err.to_string()))?;
                state.advertisements.remove(current.verified.profile_did());
                Ok(serde_json::json!({"status":"ok","data":{}}))
            }
            "send_contact_request" => {
                let source_endpoint_did = relay_source_endpoint(request)?;
                let request: DiscoveryProviderContactRequest =
                    parse_discovery_provider_request(request, "contact request submission")?;
                let envelope_bytes = decode_bytes(&request.request, "contact request")
                    .map_err(|err| ProviderError::Provider(err.to_string()))?;
                let request_hash = collaboration_message_envelope_sha256(&envelope_bytes);
                if let Some(existing) = state.requests.get(&request_hash) {
                    if existing.envelope_bytes != envelope_bytes {
                        return Err(ProviderError::Provider(
                            "contact request replay bytes do not match the stored request"
                                .to_string(),
                        ));
                    }
                    return Ok(serde_json::json!({"status":"ok","data":{}}));
                }
                let advertisement_hash = advertisement_hash_from_contact_request(&envelope_bytes)
                    .map_err(|err| ProviderError::Provider(err.to_string()))?;
                let advertisement = state
                    .advertisements
                    .values()
                    .find(|advertisement| {
                        advertisement.verified.message().envelope_sha256() == advertisement_hash
                    })
                    .cloned()
                    .ok_or_else(|| {
                        ProviderError::Provider("discovery advertisement is not active".to_string())
                    })?;
                let verified = verify_collaboration_contact_request(
                    &envelope_bytes,
                    &self.profile,
                    &advertisement.verified,
                    now,
                )
                .map_err(|err| ProviderError::Provider(err.to_string()))?;
                require_signing_endpoint(
                    &source_endpoint_did,
                    &verified.message().envelope().signer_did,
                )?;
                let request_hash = verified.message().envelope_sha256().to_string();
                let recipient_profile_did = advertisement.verified.profile_did().to_string();
                let request_exists = state.requests.contains_key(&request_hash);
                let mailbox_contains = state
                    .request_mailboxes
                    .get(&recipient_profile_did)
                    .is_some_and(|mailbox| mailbox.contains(&request_hash));
                let mailbox_len = state
                    .request_mailboxes
                    .get(&recipient_profile_did)
                    .map_or(0, Vec::len);
                if !request_exists && state.requests.len() >= MAX_DISCOVERY_TOTAL_REQUESTS {
                    return Err(ProviderError::Provider(
                        "discovery relay request capacity is full".to_string(),
                    ));
                }
                if !request_exists {
                    let payload = &verified.message().envelope().payload;
                    let signer_did = &verified.message().envelope().signer_did;
                    let (same_sender, same_device) =
                        state
                            .requests
                            .values()
                            .fold((0, 0), |(senders, devices), stored| {
                                let stored = stored.verified.message().envelope();
                                (
                                    senders
                                        + usize::from(
                                            stored.payload.sender_profile_did
                                                == payload.sender_profile_did,
                                        ),
                                    devices + usize::from(stored.signer_did == *signer_did),
                                )
                            });
                    if same_sender >= MAX_DISCOVERY_REQUESTS_PER_SENDER
                        || same_device >= MAX_DISCOVERY_REQUESTS_PER_DEVICE
                    {
                        return Err(ProviderError::Provider(
                            "discovery relay request limit reached for this sender".to_string(),
                        ));
                    }
                }
                if !mailbox_contains {
                    if mailbox_len >= MAX_DISCOVERY_REQUESTS_PER_RECIPIENT {
                        return Err(ProviderError::Provider(
                            "discovery request mailbox is full".to_string(),
                        ));
                    }
                    if total_request_mailbox_entries(&state)
                        >= MAX_DISCOVERY_TOTAL_REQUEST_MAILBOX_ENTRIES
                    {
                        return Err(ProviderError::Provider(
                            "discovery relay request mailbox capacity is full".to_string(),
                        ));
                    }
                }
                if !request_exists {
                    state.requests.insert(
                        request_hash.clone(),
                        RelayContactRequest {
                            envelope_bytes: envelope_bytes.clone(),
                            verified: verified.clone(),
                            advertisement: advertisement.clone(),
                        },
                    );
                }
                if !mailbox_contains {
                    state
                        .request_mailboxes
                        .entry(recipient_profile_did)
                        .or_default()
                        .push(request_hash);
                }
                Ok(serde_json::json!({"status":"ok","data":{}}))
            }
            "poll_requests" | "poll_decisions" => {
                let request: DiscoveryProviderMailboxPollRequest =
                    parse_discovery_provider_request(request, "discovery mailbox poll request")?;
                let envelope_bytes = decode_bytes(&request.poll, "discovery mailbox poll")
                    .map_err(|err| ProviderError::Provider(err.to_string()))?;
                let verified = verify_collaboration_discovery_mailbox_poll(
                    &envelope_bytes,
                    &self.profile,
                    now,
                )
                .map_err(|err| ProviderError::Provider(err.to_string()))?;
                let polling_endpoint_did = verified.message().envelope().signer_did.clone();
                let mailbox_profile_did = verified.profile_did();
                if verified.message().envelope().payload.sender_profile_did != mailbox_profile_did {
                    return Err(ProviderError::Provider(
                        "discovery mailbox poll Profile mismatch".to_string(),
                    ));
                }
                let data = match verified.mailbox_kind() {
                    CollaborationDiscoveryMailboxKind::Requests if op == "poll_requests" => {
                        let mut requests = Vec::new();
                        if let Some(mailbox) = state.request_mailboxes.get(mailbox_profile_did) {
                            for request_hash in mailbox {
                                let request =
                                    state.requests.get(request_hash).ok_or_else(|| {
                                        ProviderError::Provider(
                                            "discovery request mailbox state is invalid"
                                                .to_string(),
                                        )
                                    })?;
                                if request.advertisement.verified.profile_did()
                                    != mailbox_profile_did
                                {
                                    return Err(ProviderError::Provider(
                                        "discovery request mailbox state is invalid".to_string(),
                                    ));
                                }
                                if request
                                    .advertisement
                                    .verified
                                    .profile_authorizes_device(&polling_endpoint_did)
                                {
                                    requests.push(encode_bytes(&request.envelope_bytes));
                                }
                            }
                        }
                        DiscoveryProviderMailboxData {
                            requests,
                            decisions: Vec::new(),
                        }
                    }
                    CollaborationDiscoveryMailboxKind::Decisions if op == "poll_decisions" => {
                        let mut decisions = Vec::new();
                        if let Some(mailbox) = state.decision_mailboxes.get(mailbox_profile_did) {
                            for decision in mailbox {
                                let request = state
                                    .requests
                                    .get(&decision.request_hash)
                                    .ok_or_else(|| {
                                        ProviderError::Provider(
                                            "discovery decision mailbox state is invalid"
                                                .to_string(),
                                        )
                                    })?;
                                if request.verified.requester_profile_did() != mailbox_profile_did {
                                    return Err(ProviderError::Provider(
                                        "discovery decision mailbox state is invalid".to_string(),
                                    ));
                                }
                                if request
                                    .verified
                                    .profile_authorizes_device(&polling_endpoint_did)
                                {
                                    decisions.push(encode_bytes(&decision.envelope_bytes));
                                }
                            }
                        }
                        DiscoveryProviderMailboxData {
                            requests: Vec::new(),
                            decisions,
                        }
                    }
                    _ => {
                        return Err(ProviderError::Provider(
                            "discovery mailbox poll kind does not match the requested mailbox"
                                .to_string(),
                        ))
                    }
                };
                Ok(serde_json::to_value(DiscoveryProviderMailboxResponse {
                    status: "ok".to_string(),
                    data,
                })
                .expect("discovery mailbox response is serializable"))
            }
            "submit_contact_decision_receipt" => {
                let request: DiscoveryProviderDecisionReceiptRequest =
                    parse_discovery_provider_request(request, "contact decision submission")?;
                let receipt_bytes = decode_bytes(&request.receipt, "contact decision receipt")
                    .map_err(|err| ProviderError::Provider(err.to_string()))?;
                if receipt_bytes.len() > MAX_COLLABORATION_CONTACT_DECISION_RECEIPT_BYTES {
                    return Err(ProviderError::Provider(
                        "contact decision receipt exceeds the protocol byte limit".to_string(),
                    ));
                }
                let raw_receipt: SignedCollaborationContactDecisionReceipt =
                    serde_json::from_slice(&receipt_bytes).map_err(|err| {
                        ProviderError::Provider(format!(
                            "invalid contact decision receipt envelope: {err}"
                        ))
                    })?;
                let request_record = state
                    .requests
                    .get(&raw_receipt.payload.request_envelope_sha256)
                    .cloned()
                    .ok_or_else(|| {
                        ProviderError::Provider("contact request is not available".to_string())
                    })?;
                verify_collaboration_contact_decision_receipt(
                    &receipt_bytes,
                    &request_record.verified,
                    &request_record.advertisement.verified,
                    now,
                )
                .map_err(|err| ProviderError::Provider(err.to_string()))?;
                let requester_profile_did =
                    request_record.verified.requester_profile_did().to_string();
                let existing_decision = state
                    .decision_mailboxes
                    .get(&requester_profile_did)
                    .and_then(|mailbox| {
                        mailbox.iter().find(|receipt| {
                            receipt.request_hash == raw_receipt.payload.request_envelope_sha256
                        })
                    });
                if let Some(existing_decision) = existing_decision {
                    if existing_decision.envelope_bytes != receipt_bytes {
                        return Err(ProviderError::Provider(
                            "contact request already has a different terminal decision".to_string(),
                        ));
                    }
                }
                let mailbox_contains = existing_decision.is_some();
                let mailbox_len = state
                    .decision_mailboxes
                    .get(&requester_profile_did)
                    .map_or(0, Vec::len);
                if !mailbox_contains {
                    if mailbox_len >= MAX_DISCOVERY_RECEIPTS_PER_RECIPIENT {
                        return Err(ProviderError::Provider(
                            "discovery decision mailbox is full".to_string(),
                        ));
                    }
                    if total_decision_mailbox_entries(&state)
                        >= MAX_DISCOVERY_TOTAL_DECISION_MAILBOX_ENTRIES
                    {
                        return Err(ProviderError::Provider(
                            "discovery relay decision mailbox capacity is full".to_string(),
                        ));
                    }
                }
                if !mailbox_contains {
                    state
                        .decision_mailboxes
                        .entry(requester_profile_did)
                        .or_default()
                        .push(RelayDecision {
                            envelope_bytes: receipt_bytes,
                            request_hash: raw_receipt.payload.request_envelope_sha256.clone(),
                        });
                }
                if let Some(request_mailbox) = state
                    .request_mailboxes
                    .get_mut(request_record.advertisement.verified.profile_did())
                {
                    request_mailbox.retain(|request_hash| {
                        request_hash != &raw_receipt.payload.request_envelope_sha256
                    });
                    if request_mailbox.is_empty() {
                        state
                            .request_mailboxes
                            .remove(request_record.advertisement.verified.profile_did());
                    }
                }
                Ok(serde_json::json!({"status":"ok","data":{}}))
            }
            PROFILE_CONTACT_SEND_OP => self.send_profile_contact_request(&mut state, request, now),
            PROFILE_CONTACT_POLL_OP => self.poll_profile_mailbox(&state, request, now),
            PROFILE_CONTACT_DECISION_OP => {
                self.submit_profile_contact_decision(&mut state, request, now)
            }
            _ => Err(ProviderError::Provider(
                UNSUPPORTED_RELAY_OPERATION.to_string(),
            )),
        }
    }
}
