//! The pass of a paid app: what it costs, whether the person has it, and how a
//! purchase of it stands. Home asks the chain and Wallet, records the purchase
//! before it asks for money, and goes on with that one record however often a
//! person presses. This file reads Home's answers and says them in words.

use serde_json::{json, Value};

use crate::media::{DECLINED, NOBODY_KNOWS};
use crate::store::text;
use crate::words::{decimal, shifted, short_address};

const COIN: &str = "0x0000000000000000000000000000000000000000";
/// Home has kept the purchase, and got no answer about it.
const SILENT: &str = "silent";

/// What one seller asks for the pass. Price and coin go back to Home exactly as
/// they came.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Terms {
    pub seller: String,
    price: String,
    coin: String,
    /// The price as a person reads it, to the last digit.
    pub says: String,
}

impl Terms {
    fn read(value: &Value) -> Option<Self> {
        let field = |name: &str| value[name].as_str().map(str::to_owned);
        let (price, coin) = (field("price")?, field("pay_token")?);
        let digits = decimal(&price)?;
        let currency = &value["currency"];
        let symbol = text(currency, "symbol", 40);
        let places = currency["decimals"]
            .as_u64()
            .filter(|places| *places <= 36)?;
        Some(Self {
            seller: field("seller")?,
            says: format!("{} {symbol}", shifted(&digits, places as usize)),
            price,
            coin,
        })
    }

    fn ask(&self, id: &str) -> Value {
        json!({"id": id, "seller": self.seller, "price": self.price, "pay_token": self.coin})
    }

    pub fn seller(&self) -> String {
        short_address(&self.seller)
    }
}

/// What Home says about the pass now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pass {
    Held,
    /// A purchase is recorded: it can only go on on these terms. `mine` is
    /// false for one that Marketplace started elsewhere.
    Buying {
        paid: bool,
        mine: bool,
        terms: Option<Terms>,
    },
    Offered {
        chain: String,
        offers: Vec<Terms>,
    },
    Refused(Refusal),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    code: String,
    said: String,
    /// Home has recorded a purchase, so nobody says that nothing was paid.
    started: bool,
    /// The seller still offers the pass, on other terms.
    current: bool,
}

impl Refusal {
    pub fn short_of_funds(&self) -> bool {
        matches!(
            self.code.as_str(),
            "not_enough_money" | "insufficient_balance" | "insufficient_gas"
        )
    }

    pub fn off(&self) -> bool {
        self.code == "paid_apps_off"
    }
    pub fn code(code: &str) -> Self {
        Self {
            code: code.into(),
            said: String::new(),
            started: false,
            current: false,
        }
    }

    /// The same reason, whatever became of the money.
    pub fn is_like(&self, other: &Self) -> bool {
        (&self.code, &self.said, self.current) == (&other.code, &other.said, other.current)
    }

    fn read(value: &Value) -> Self {
        let own = text(value, "said", 500);
        Self {
            code: text(value, "code", 64),
            said: match own.is_empty() {
                true => text(value, "message", 500),
                false => own,
            },
            started: value["started"] == true,
            current: value["current"].is_object(),
        }
    }
}

impl Pass {
    pub fn read(answer: &Value) -> Self {
        let unchecked = || Self::Refused(Refusal::code("pass_unchecked"));
        match answer["state"].as_str() {
            Some("held") => Self::Held,
            Some("buying") => Self::Buying {
                paid: answer["paid"] == true,
                mine: answer["mine"] == true,
                terms: Terms::read(&answer["offer"]),
            },
            Some("offered") => {
                let offers = answer["offers"].as_array().into_iter().flatten();
                let offers: Vec<_> = offers.filter_map(Terms::read).take(8).collect();
                match offers.is_empty() {
                    true => unchecked(),
                    false => Self::Offered {
                        chain: text(answer, "chain", 100),
                        offers,
                    },
                }
            }
            Some("refused") => Self::Refused(Refusal::read(answer)),
            _ => unchecked(),
        }
    }
}

/// What became of a press on Buy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    Held,
    /// Home works on it, or Wallet or the chain has the next word.
    Waits(String),
    Refused(Refusal),
    /// No answer arrived. If that was the end, the same request would buy anew.
    Lost,
}

impl Said {
    pub fn read(answer: Option<&Value>) -> Self {
        let Some(answer) = answer else {
            return Self::Lost;
        };
        match answer["state"].as_str() {
            Some("held") => Self::Held,
            Some("waiting") => Self::Waits(text(answer, "stage", 64)),
            Some("refused") => {
                let refusal = Refusal::read(answer);
                // A purchase that Home has kept goes on when the chain is
                // silent for a while.
                let silent = ["unavailable", "pass_unchecked"].contains(&refusal.code.as_str());
                match refusal.started && silent {
                    true => Self::Waits(SILENT.into()),
                    false => Self::Refused(refusal),
                }
            }
            _ => Self::Lost,
        }
    }
}

/// One press on Buy, until its last answer.
#[derive(Clone, Debug)]
pub struct Press {
    pub terms: Terms,
    /// None: Home has not answered yet.
    pub stage: Option<String>,
    /// Home said that the purchase waits, so it has recorded one.
    pub recorded: bool,
    /// This app asks no more about it.
    pub over: bool,
    /// Why it ended without a pass.
    pub refused: Option<Refusal>,
    pub due: Option<u64>,
    pub until: u64,
}

impl Press {
    pub fn new(terms: Terms, until: u64) -> Self {
        Self {
            terms,
            stage: None,
            recorded: false,
            over: false,
            refused: None,
            due: None,
            until,
        }
    }

    /// The same question again never starts a second purchase after another
    /// window heard the end of this one.
    pub fn ask(&self, id: &str) -> Value {
        let mut ask = self.terms.ask(id);
        if self.recorded {
            ask["go_on"] = json!(true);
        }
        ask
    }

    pub fn waits(&mut self, stage: String, again: u64) {
        // SILENT also comes only from an answer with started=true.
        self.recorded = true;
        self.stage = Some(stage);
        self.due = Some(again);
    }

    /// The person has something to do in Wallet.
    pub fn in_wallet(&self) -> bool {
        let asks = ["allowance_approval", "purchase_approval"];
        self.stage
            .as_deref()
            .is_some_and(|stage| asks.contains(&stage))
    }

    /// `asks`: Home asks about the publisher first.
    pub fn says(&self, numbered: bool, asks: bool) -> &'static str {
        match self.stage.as_deref() {
            Some("allowance_approval") => "Wallet waits for your answer. First you allow the payment, then you pay.",
            Some("purchase_approval") => "Wallet waits for your answer. It shows the amount, the receiver and the chain.",
            Some("external_wallet_result") => NOBODY_KNOWS,
            Some("chain_settlement") => "Home handed your request to the chain, and the chain has not confirmed it yet. You can close this window. Home never pays twice.",
            Some("access_evidence") => "Your payment is confirmed. Home is checking for your pass. You can close this window. Home never pays twice.",
            Some(SILENT) => "There is no answer yet. Home asks again, and starts no second purchase.",
            _ if asks => "Home asks if you trust this publisher. You can pay when you agree.",
            _ if numbered => "Home enters your copy.",
            _ => "Home prepares the payment.",
        }
    }
}

/// Why there is no pass, and what happened to the money. `pressed`: the terms
/// that the person pressed Buy on.
pub fn why(refusal: &Refusal, pressed: Option<&Terms>, numbered: bool) -> String {
    let Refusal { code, said, .. } = refusal;
    let own = |otherwise: &'static str| match said.is_empty() {
        true => otherwise.to_string(),
        false => said.clone(),
    };
    let not_finished = "The purchase did not finish.";
    // These say themselves what happened to the money, or are no answer to a
    // press.
    let (text, whole) = match code.as_str() {
        "paid_apps_off" => (crate::market::sale::OFF.into(), true),
        "pass_not_sold" if numbered => ("Every copy of this app has an owner. Under Your copies you see whether somebody sells one on.".into(), true),
        "pass_unchecked" if numbered => ("Home cannot read the register of copies right now. Try again.".into(), false),
        "pass_unsupported" => ("This Home has no settings for the chain that holds this pass, so it can neither check nor buy it.".into(), true),
        "pass_unchecked" => ("Home got no answer from the chain or from Wallet about this pass. Try again.".into(), false),
        "pass_not_sold" => ("Nobody sells the pass for this app right now.".into(), true),
        "pass_other_currency" => ("The pass is sold only in a currency that this Home does not know, so it cannot show you the price.".into(), true),
        "not_enough_money" if pressed.is_some_and(|terms| terms.coin != COIN) => ("You need more tokens for the price or more coins for the fee.".into(), false),
        "not_enough_money" => ("Your wallet has less than the price and the fee.".into(), false),
        "insufficient_balance" => ("Your wallet has less than the price.".into(), false),
        "insufficient_gas" => ("Your wallet has too little to pay the fee.".into(), false),
        "bought_before" => ("You bought this pass before, and none of your wallets holds it now. Home does not buy it a second time.".into(), true),
        "already_owned" => ("You got this item in Marketplace before. Home does not buy it a second time.".into(), true),
        "purchase_ended" => ("This purchase has ended. Look in your wallet before you buy again.".into(), true),
        "chain_refused" => ("The chain refused this purchase. The price was not paid. The fee was.".into(), true),
        "own_offer" => ("You are the one who sells this pass, so you cannot buy it.".into(), false),
        "attempt_in_progress" => (ELSEWHERE.into(), false),
        "declined" | "approval_rejected" => (DECLINED.into(), false),
        "approval_expired" => ("This request expired before you answered it in your wallet. Try again.".into(), false),
        "no_wallet" => ("You need a wallet to buy this pass. Make one in Wallet.".into(), false),
        "not_owner" => (own("Only the owner of this Home can buy an app."), false),
        "no_publisher" => ("The publisher was not approved.".into(), false),
        "terms_changed" if refusal.current => ("The price changed. Look at the new price before you buy.".into(), false),
        "terms_changed" => ("This offer has ended.".into(), false),
        "app_refused" => (own(not_finished), false),
        "maybe_sent" | "copy_refused" => (own(not_finished), true),
        _ => (not_finished.into(), false),
    };
    match pressed {
        Some(_) if !whole && refusal.started => {
            format!("{text} Your purchase is kept. Home starts no second one.")
        }
        // To allow a coin has a fee of its own, so there "nothing" may not be
        // true.
        Some(terms) if !whole && terms.coin == COIN => format!("{text} Nothing was paid."),
        Some(_) if !whole => format!("{text} The price was not paid."),
        _ => text,
    }
}

pub const ELSEWHERE: &str = "You already started to buy this pass, at another price or in another place in Marketplace. Finish that first.";

/// What a person gets for the price.
pub fn what_you_get(name: &str, numbered: bool) -> Vec<String> {
    match numbered {
        true => vec![
            format!("One numbered copy of {name}. You find it under Your copies."),
            "It stays yours when you remove the app, and when its maker has stopped.".into(),
            "You pay with test coins. They are for trying this out and are not money.".into(),
        ],
        false => vec![
            format!("One pass for {name}. The app opens for whoever holds it."),
            "The pass is in the wallet that pays. It stays there when you remove the app.".into(),
            "You pay the price, and the fee of the chain. Wallet shows both before you approve."
                .into(),
        ],
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn terms(price: &str) -> Value {
        json!({"seller": "0x1111111111111111111111111111111111111111", "price": price,
            "pay_token": COIN, "quantity": "0x1", "payment_processor": null,
            "currency": {"symbol": "ETH", "decimals": 18}})
    }

    #[test]
    fn a_price_is_said_to_the_last_digit_or_not_at_all() {
        let read = |price: &str| Terms::read(&terms(price)).map(|terms| terms.says);
        assert_eq!(read("0x2386f26fc10000").unwrap(), "0.01 ETH");
        assert_eq!(
            read("0x2386f26fc10001").unwrap(),
            "0.010000000000000001 ETH"
        );
        assert_eq!(read("5"), None);
        let mut unnamed = terms("0x1");
        unnamed["currency"] = Value::Null;
        assert_eq!(Terms::read(&unnamed), None);
        let none = json!({"state": "offered", "offers": [unnamed]});
        assert_eq!(
            Pass::read(&none),
            Pass::Refused(Refusal::code("pass_unchecked"))
        );
        assert_eq!(
            Pass::read(&json!({})),
            Pass::Refused(Refusal::code("pass_unchecked"))
        );
    }

    #[test]
    fn every_end_of_a_press_says_what_became_of_the_money() {
        let pressed = Terms::read(&terms("0x5")).unwrap();
        let end = |answer: Value| match Said::read(Some(&answer)) {
            Said::Refused(refusal) => why(&refusal, Some(&pressed), false),
            other => panic!("{answer}: {other:?}"),
        };
        let refused = |code: &str, started: bool| {
            end(json!({"state": "refused", "code": code, "started": started}))
        };
        assert_eq!(
            refused("declined", false),
            format!("{DECLINED} Nothing was paid.")
        );
        assert!(refused("not_enough_money", true).ends_with("Home starts no second one."));
        assert!(refused("chain_refused", true).ends_with("The fee was."));
        assert!(refused("bought_before", true).ends_with("a second time."));
        assert_eq!(
            refused("something new", false),
            "The purchase did not finish. Nothing was paid."
        );
        let sent = json!({"state": "refused", "code": "maybe_sent", "started": true,
            "message": "It may already have been sent. Check your wallet."});
        assert_eq!(
            end(sent),
            "It may already have been sent. Check your wallet."
        );
        let changed = json!({"state": "refused", "code": "terms_changed", "current": terms("0x6")});
        assert!(end(changed).starts_with("The price changed."));
        // A chain that is silent does not end a purchase that Home has kept.
        let silent = json!({"state": "refused", "code": "unavailable", "started": true});
        assert_eq!(Said::read(Some(&silent)), Said::Waits("silent".into()));
        for lost in [None, Some(&json!({"state": "unknown"})), Some(&json!({}))] {
            assert_eq!(Said::read(lost), Said::Lost);
        }
    }
}
