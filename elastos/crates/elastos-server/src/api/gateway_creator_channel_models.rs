use serde::Serialize;

/// One channel a creator may mint on, as the directory reports it.
///
/// Everything here is display: a reader decides what to show, never what is
/// permitted. `address` is the only field the mint itself uses, and it is
/// checked on chain before anything is signed.
#[derive(Debug, Clone, Serialize)]
pub(super) struct CreatorChannelEntry {
    pub(super) address: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) name: String,
    /// True for the channel this Runtime is configured to mint on, which is
    /// offered whether or not the directory knows about it.
    pub(super) configured: bool,
}

#[derive(Debug, Serialize)]
pub(super) struct CreatorChannelsResponse {
    #[serde(rename = "asOf")]
    pub(super) as_of: u64,
    pub(super) stale: bool,
    /// The directory could not be read. The picker still works: it keeps the
    /// configured channel and a typed address.
    pub(super) unavailable: bool,
    /// The directory has not been approved for external HTTP yet, so the page
    /// can offer the approval rather than reporting a failure.
    #[serde(rename = "needsApproval")]
    pub(super) needs_approval: bool,
    pub(super) channels: Vec<CreatorChannelEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) note: Option<String>,
    /// Why there was nobody to ask the directory about, as a stable code the
    /// page turns into the one step that fixes it. Approving the directory
    /// fixes none of these, so `needs_approval` is never set with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reason: Option<&'static str>,
}
