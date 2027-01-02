//! What the phone allowed, cut down to what Home asked for.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub(crate) const SIGN: &str = "personal_sign";
pub(crate) const PAY: &str = "eth_sendTransaction";
pub(crate) const ACCOUNTS_CHANGED: &str = "accountsChanged";
pub(crate) const CHAIN_CHANGED: &str = "chainChanged";

/// More than any phone has for the chains of Home. A longer list is refused, not
/// cut: Home would show a part as the whole.
pub(crate) const MAX_ACCOUNTS: usize = 256;

/// One address on one chain, and what the phone lets Home ask of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub chain: u64,
    /// As the phone spells it.
    pub address: String,
    pub can_sign: bool,
    pub can_pay: bool,
}

/// All of it is a wish, so a phone that knows only one of the chains can say yes.
pub(crate) fn wish(chains: &[u64]) -> Value {
    let chains: Vec<_> = chains
        .iter()
        .map(|chain| format!("eip155:{chain}"))
        .collect();
    json!({"eip155": {"chains": chains, "methods": [SIGN, PAY],
        "events": [ACCOUNTS_CHANGED, CHAIN_CHANGED]}})
}

pub(crate) fn is_address(text: &str) -> bool {
    text.strip_prefix("0x")
        .is_some_and(|rest| rest.len() == 40 && rest.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// A number in its one spelling.
pub(crate) fn whole_number(text: &str) -> Option<u64> {
    text.parse()
        .ok()
        .filter(|chain: &u64| chain.to_string() == text)
}

/// `None`: the list cannot be read. What Home did not ask for is left out.
pub(crate) fn cut(namespaces: &Value, chains: &[u64]) -> Option<Vec<Account>> {
    let mut kept: Vec<Account> = Vec::new();
    for (name, allowed) in namespaces.as_object()? {
        // `eip155` for all its chains, or `eip155:1` for one of them.
        let only = match name.strip_prefix("eip155") {
            Some("") => None,
            Some(rest) if rest.starts_with(':') => Some(whole_number(&rest[1..])?),
            _ => continue,
        };
        let methods: Vec<&str> = allowed["methods"]
            .as_array()?
            .iter()
            .map(Value::as_str)
            .collect::<Option<_>>()?;
        for account in allowed["accounts"].as_array()? {
            let mut parts = account.as_str()?.split(':');
            let (Some("eip155"), Some(chain), Some(address), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return None;
            };
            let chain = whole_number(chain)?;
            if !is_address(address) || only.is_some_and(|only| only != chain) {
                return None;
            }
            let (can_sign, can_pay) = (methods.contains(&SIGN), methods.contains(&PAY));
            if !chains.contains(&chain) || !(can_sign || can_pay) {
                continue;
            }
            let full = kept.len() >= MAX_ACCOUNTS;
            match kept
                .iter_mut()
                .find(|known| known.chain == chain && known.address.eq_ignore_ascii_case(address))
            {
                Some(known) => {
                    known.can_sign |= can_sign;
                    known.can_pay |= can_pay;
                }
                None if full => return None,
                None => kept.push(Account {
                    chain,
                    address: address.to_owned(),
                    can_sign,
                    can_pay,
                }),
            }
        }
    }
    Some(kept)
}
