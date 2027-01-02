//! The custody route of an item this person already bought here.

use super::*;

/// The listing's `custody_route`, stated only when proven.
pub(crate) fn market_custody_route(custody: &MarketItemCustody) -> Option<&'static str> {
    match custody {
        MarketItemCustody::Pool => Some("pool"),
        MarketItemCustody::Unresolved => Some("unresolved"),
        MarketItemCustody::NotHeldHere | MarketItemCustody::Unknown => None,
    }
}

/// [`verified_market_item_custody`] for the card of `authority`. An item this
/// person holds opens through the pool an earlier release found for it.
pub(super) fn card_custody(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    verified: &VerifiedMarketItem,
) -> MarketItemCustody {
    let custody = verified_market_item_custody(state, verified);
    if custody == MarketItemCustody::Unresolved
        && crate::custody_pool_resolver::held_in_resolved_pool(
            &state.data_dir,
            authority.verified_context().principal_id(),
            verified,
            crate::auth::now_ts(),
        )
    {
        return MarketItemCustody::Pool;
    }
    custody
}
