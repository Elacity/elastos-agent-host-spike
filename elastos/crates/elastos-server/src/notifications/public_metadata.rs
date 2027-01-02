//! The card about public metadata.

use super::*;

/// The public metadata card's state (META-PUBLIC A4 §1.3), first match wins
/// in the order of its variants. Built once per read from one snapshot that
/// both the card and its Home events signature use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicMetadataCard {
    /// The withdrawal marker is present, or unreadable.
    Stopping { stop_pending: Option<String> },
    /// The consent record cannot be read.
    ConsentUnreadable,
    /// Enabled, and sharing is offered.
    Sharing,
    /// Enabled, and sharing is not offered now; `reason` names why.
    Paused { reason: String },
    /// No record or Disabled, and sharing is offered.
    Offer { step_up_request: serde_json::Value },
    /// No record or Disabled, and sharing is not offered: no card.
    Hidden,
}

/// The public store's last definite reading (never a live provider read).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicMetadataStoreReading {
    pub running: bool,
    pub ready: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicMetadataCardState {
    pub card: PublicMetadataCard,
    pub store: Option<PublicMetadataStoreReading>,
    /// When the state it shows began (the marker's or the consent's time).
    pub since: u64,
}

pub(super) const PUBLIC_METADATA_CARD_ID: &str = "public-metadata";
pub(super) const PUBLIC_METADATA_KINDS: [&str; 5] = [
    crate::custody_surface::INBOX_KIND_PUBLIC_METADATA_CONSENT,
    crate::custody_surface::INBOX_KIND_PUBLIC_METADATA_SHARING,
    crate::custody_surface::INBOX_KIND_PUBLIC_METADATA_PAUSED,
    crate::custody_surface::INBOX_KIND_PUBLIC_METADATA_STOPPING,
    crate::custody_surface::INBOX_KIND_PUBLIC_METADATA_UNREADABLE,
];

impl PublicMetadataCardState {
    pub(super) fn kind(&self) -> Option<&'static str> {
        Some(match self.card {
            PublicMetadataCard::Stopping { .. } => {
                crate::custody_surface::INBOX_KIND_PUBLIC_METADATA_STOPPING
            }
            PublicMetadataCard::ConsentUnreadable => {
                crate::custody_surface::INBOX_KIND_PUBLIC_METADATA_UNREADABLE
            }
            PublicMetadataCard::Sharing => {
                crate::custody_surface::INBOX_KIND_PUBLIC_METADATA_SHARING
            }
            PublicMetadataCard::Paused { .. } => {
                crate::custody_surface::INBOX_KIND_PUBLIC_METADATA_PAUSED
            }
            PublicMetadataCard::Offer { .. } => {
                crate::custody_surface::INBOX_KIND_PUBLIC_METADATA_CONSENT
            }
            PublicMetadataCard::Hidden => return None,
        })
    }

    /// The admin's Home events line (A45-F3):
    /// `public-metadata:<card kind>:<liveness>:<ready>:<stop_pending sha256
    /// prefix>`. No time and no peer count, so it moves only when the card
    /// would.
    pub fn realtime_signature(&self) -> String {
        let liveness = match self.store {
            Some(reading) if reading.running => "running",
            Some(_) => "down",
            None => "none",
        };
        let ready = self.store.is_some_and(|reading| reading.ready);
        let stop_pending = match &self.card {
            PublicMetadataCard::Stopping {
                stop_pending: Some(reason),
            } => hex::encode(Sha256::digest(reason.as_bytes()))[..16].to_string(),
            _ => String::new(),
        };
        format!(
            "public-metadata:{}:{liveness}:{ready}:{stop_pending}",
            self.kind().unwrap_or("none")
        )
    }
}

pub(super) fn public_metadata_entry(
    state: &PublicMetadataCardState,
) -> Option<NotificationEntryView> {
    let kind = state.kind()?;
    let stop = || NotificationActionRef {
        app: "inbox".to_string(),
        action_id: crate::custody_surface::INBOX_ACTION_PUBLIC_METADATA_STOP.to_string(),
    };
    let (title, body, action_ref, severity, read, step_up_request) = match &state.card {
        PublicMetadataCard::Stopping { stop_pending } => (
            say!("server.stopping_metadata_sharing").to_string(),
            match stop_pending {
                None => "Stopping…".to_string(),
                Some(reason) => format!(
                    say!("server.still_stopping_reason_your_home_keeps_trying"),
                    reason = reason
                ),
            },
            stop(),
            if stop_pending.is_some() {
                NotificationSeverity::Attention
            } else {
                NotificationSeverity::Info
            },
            stop_pending.is_none(),
            None,
        ),
        PublicMetadataCard::ConsentUnreadable => (
            say!("server.metadata_sharing").to_string(),
            say!("server.metadata_sharing_state_cant_be_read_stop").to_string(),
            stop(),
            NotificationSeverity::Attention,
            false,
            None,
        ),
        PublicMetadataCard::Sharing => (
            say!("server.metadata_sharing_is_on_2").to_string(),
            format!(
                say!("server.your_home_shares_minted_assets_metadata_on"),
                store = match state.store {
                    Some(reading) if reading.running && reading.ready => {
                        say!("server.its_public_ipfs_node_is_ready")
                    }
                    Some(reading) if reading.running =>
                        say!("server.its_public_ipfs_node_is_starting"),
                    Some(_) => say!("server.its_public_ipfs_node_is_not_running"),
                    None => "",
                }
            ),
            stop(),
            NotificationSeverity::Info,
            true,
            None,
        ),
        PublicMetadataCard::Paused { reason } => (
            say!("server.metadata_sharing_is_paused").to_string(),
            format!(
                say!("server.metadata_sharing_is_paused_on_this_home"),
                reason = reason
            ),
            stop(),
            NotificationSeverity::Info,
            true,
            None,
        ),
        // A quiet standing card: info AND an explicit `read: true`, since an
        // info entry alone still counts unread. It keeps no read or dismiss
        // state of its own.
        PublicMetadataCard::Offer { step_up_request } => (
            say!("server.share_minted_assets_metadata_on_public_ipfs").to_string(),
            crate::public_metadata_consent::CONSENT_WORDING.to_string(),
            NotificationActionRef {
                app: "inbox".to_string(),
                action_id: crate::custody_surface::INBOX_ACTION_PUBLIC_METADATA_ENABLE.to_string(),
            },
            NotificationSeverity::Info,
            true,
            Some(step_up_request.clone()),
        ),
        PublicMetadataCard::Hidden => return None,
    };
    Some(NotificationEntryView {
        id: PUBLIC_METADATA_CARD_ID.to_string(),
        source_app: "creator".to_string(),
        kind: kind.to_string(),
        title,
        body,
        action_ref: Some(action_ref),
        created_at: state.since,
        expires_at: None,
        severity,
        read,
        acted: false,
        dismissed: false,
        passkey_approval: step_up_request.is_some(),
        step_up_request,
    })
}

/// Projects the public metadata card into one read response. Pure: the
/// caller builds the snapshot (admin only), and this never reads state.
pub fn project_public_metadata_notifications(
    summary: &mut NotificationSummary,
    state: &PublicMetadataCardState,
) {
    summary
        .entries
        .retain(|entry| !PUBLIC_METADATA_KINDS.contains(&entry.kind.as_str()));
    if let Some(entry) = public_metadata_entry(state) {
        summary.entries.push(entry);
    }
    summary.unread_count = summary.entries.iter().filter(|entry| !entry.read).count();
    summary.attention_count = summary
        .entries
        .iter()
        .filter(|entry| entry.severity == NotificationSeverity::Attention)
        .count();
}
