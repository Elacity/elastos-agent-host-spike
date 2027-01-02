//! The words with which Runtime and Wallet record how a payment ended.

/// Canonical reason when the owner dismisses an approved WalletConnect send.
pub const WALLETCONNECT_DISMISSAL_REASON: &str =
    "Wallet approval dismissed through Runtime authority";

/// The outside wallet was asked, and it said no.
pub const CONNECTOR_DECLINED_REASON: &str = "Declined by wallet";

/// Home stopped after the handover and before it asked the outside wallet, so
/// surely nothing was signed.
pub const CONNECTOR_NOT_ASKED_REASON: &str = "Stopped before the wallet was asked";

/// Nobody knows whether the outside wallet sent this payment, and its owner
/// looked there and says that it did not. An earlier Home reads such a record
/// as one that the wallet declined.
pub const OWNER_SAYS_NOT_SENT_REASON: &str = "The owner says that this payment was not sent";

/// Whether only this side gave the payment up: its owner dismissed it, or says
/// that it was not sent. The outside wallet can still report the hash then.
/// Runtime and Wallet both ask here, so that no hash is lost between them.
pub fn payment_given_up_here(rejection_reason: Option<&str>, wallet_answered: bool) -> bool {
    match rejection_reason {
        Some(OWNER_SAYS_NOT_SENT_REASON) => true,
        Some(WALLETCONNECT_DISMISSAL_REASON) => !wallet_answered,
        _ => false,
    }
}

/// Why a payment that was signed is over: Home stopped after the signature and
/// before it began to send, and sends it no more.
pub const TRANSACTION_NOT_SENT_REASON: &str =
    "This payment was not sent. Home stopped before it could send it. Start a new one.";

/// Whether Runtime ended a signed payment with one of its two reasons, so that
/// Wallet waits for no outcome of it any more.
pub fn signed_payment_is_over(reason: &str) -> bool {
    matches!(
        reason,
        TRANSACTION_NOT_SENT_REASON | TRANSACTION_NUMBER_USED_REASON
    )
}

/// Why a payment that was signed is over: Runtime found on the chain that its
/// address used the payment's number for another one. Wallet keeps the signed
/// record and waits for no outcome of it any more.
pub const TRANSACTION_NUMBER_USED_REASON: &str =
    "This payment was not made. The address already used its number for another payment. Start a new one.";
