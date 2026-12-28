//! What remote seals left on a Home: the storage they are charged for, and the
//! one word an older Home may answer with. The upload itself is not in the
//! program any more, because a node admits no share that it brings. How it
//! worked stays under test.

pub(crate) mod storage;

pub(crate) const SEAL_SHARE_RECEIPTS_PENDING: &str = "seal_share_receipts_pending";

#[cfg(all(test, feature = "product-bundle"))]
pub(crate) mod tests;
