//! The sum across all cards and what the person needs to know about it.

use super::NOT_LOST;
use crate::app::Wallet;
use crate::data::{change_of_a_day, coin_amounts, portfolio, Address};
use crate::text::{self, HIDDEN, NOTHING_YET};

impl Wallet {
    pub(super) fn change(&self) -> Option<f64> {
        let any = self
            .all
            .iter()
            .any(|address| address.known() && address.has_price());
        (any && !self.hidden).then(|| change_of_a_day(&self.all))
    }

    pub fn total(&self) -> String {
        if self.all.is_empty() {
            return "—".into();
        }
        if self.hidden {
            return HIDDEN.into();
        }
        if !self.all.iter().any(Address::known) {
            return NOTHING_YET.into();
        }
        let usd: f64 = portfolio(&self.all).map(|asset| asset.usd).sum();
        if usd > 0.0 {
            return text::money(usd, self.currency, &self.prices);
        }
        // Without a price the coins themselves are said, each for itself.
        let coins = coin_amounts(portfolio(&self.all));
        if !coins.is_empty() {
            return coins;
        }
        if self.prices.is_empty() && self.prices_none {
            return NOTHING_YET.into();
        }
        text::money(0.0, self.currency, &self.prices)
    }

    pub fn balance_note(&self) -> String {
        if self.all.is_empty() {
            return if self.unread {
                NOT_LOST.into()
            } else {
                "You have no wallet yet.".into()
            };
        }
        if !self.balances_read && !self.all.iter().any(Address::known) {
            return "Loading balances".into();
        }
        let assets = || self.all.iter().flat_map(|address| &address.assets);
        if self.balances_read && self.all.iter().any(Address::incomplete) {
            let said = if assets().any(|asset| asset.units.is_some()) {
                "Some balances could not be checked. The total is incomplete."
            } else {
                "Balances could not be checked."
            };
            // The one cause that the person can end alone.
            let why = if self.made_up {
                " A VPN app on this computer hides the real address. Turn off its fake-IP mode."
            } else {
                ""
            };
            return format!("{said}{why}");
        }
        if !self.old.is_empty() {
            return "Some balances are from before. Home could not check them again.".into();
        }
        let unpriced: std::collections::BTreeSet<&str> = assets()
            .filter(|asset| asset.held() && !asset.has_price)
            .map(|asset| asset.coin)
            .collect();
        if self.prices_none && self.prices.is_empty() {
            return "Home could not get prices.".into();
        }
        if !unpriced.is_empty() {
            let coins: Vec<&str> = unpriced.into_iter().collect();
            let coins = coins.join(" and ");
            return format!("Home has no price for {coins}. The total is incomplete.");
        }
        if self.prices_old && !self.prices.is_empty() {
            return "These prices are old. Home could not get new ones.".into();
        }
        String::new()
    }
}
