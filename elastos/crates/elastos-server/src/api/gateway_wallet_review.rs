//! What a built-in Wallet account would sign, read from the stored request that
//! Wallet signs. A request that cannot be read completely has no review, and
//! Home then refuses to approve it.

use super::*;
use elastos_protected_content_contracts::RightsRequestAnyV1;
use serde_json::{json, Map, Value};

/// More rows than a person can read in one request.
const MAX_TYPED_DATA_ROWS: usize = 1_000;

/// The hash of the stored payload, when it is the one Wallet signs under.
pub(in crate::api::gateway) fn stored_payload_hash(record: &Value) -> Option<String> {
    let bytes = serde_json::to_vec(record.get("payload")?).ok()?;
    let hash = format!("0x{:x}", Sha256::digest(bytes));
    (record["payload_hash"] == hash).then_some(hash)
}

pub(in crate::api::gateway) fn managed_signing_review(record: &Value) -> Option<Value> {
    stored_payload_hash(record)?;
    let payload = record.get("payload")?;
    let text = |field: &str| payload.get(field)?.as_str();
    let account = record.get("address")?.as_str()?;
    let own = |field: &str| text(field).is_some_and(|a| a.eq_ignore_ascii_case(account));
    match record.get("intent")?.as_str()? {
        "transaction_intent" => {
            let chain = payload.get("chain_id")?.as_u64()?;
            if !own("from")
                || text("transaction_type")? != "eip155_legacy"
                || record["chain_namespace"] != format!("eip155:{chain}")
            {
                return None;
            }
            let transaction =
                gateway_transaction_effects::checked_tx_fields(payload, chain, None).ok()?;
            Some(json!({"kind": "payment", "transaction": transaction}))
        }
        "browser_personal_sign" => {
            if !own("address") || text("method")? != "personal_sign" {
                return None;
            }
            let message = text("message").filter(|message| !message.is_empty())?;
            Some(message_review(message))
        }
        "browser_typed_data_sign" => {
            if !own("address") {
                return None;
            }
            typed_data_review(&serde_json::from_str(text("typed_data_canonical")?).ok()?)
        }
        "bitcoin_bip322_proof" => {
            let message = text("message").filter(|message| !message.is_empty())?;
            Some(json!({"kind": "message", "text": message}))
        }
        elastos_wallet_contract::PROTECTED_CONTENT_RIGHTS_SIGNATURE_INTENT => {
            let bytes = hex::decode(text("canonical_rights_request_hex")?).ok()?;
            let request = RightsRequestAnyV1::from_canonical_bytes(&bytes).ok()?;
            Some(json!({"kind": "message", "text": request.signing_message().ok()?}))
        }
        _ => None,
    }
}

/// `buyAccess` with the chain's own money and with a token, and a token's
/// `approve`, as the chain provider writes them.
const BUY_WITH_COIN: &str = "0xf7580ad9";
const BUY_WITH_TOKEN: &str = "0x0ede2294";
const ALLOW_TOKEN: &str = "0x095ea7b3";
/// `mint(string,uint16,bytes,bytes)`, which makes the passes of an app and puts
/// them up for sale in one step.
const SELL_PASSES: &str = "0x47cbeeb4";

/// What a purchase of Marketplace pays, and to whom. The instruction that is
/// signed must say the same as what Runtime wrote beside it, or there is
/// nothing to show. The caller checks that Runtime wrote it.
pub(in crate::api::gateway) fn purchase_review(payload: &Value) -> Option<Value> {
    let text = |field: &str| payload.get(field)?.as_str();
    let data = text("data")?;
    let (selector, words) = data.split_at_checked(10)?;
    let words: Vec<&str> = (0..words.len())
        .step_by(64)
        .map(|at| words.get(at..at + 64))
        .collect::<Option<_>>()?;
    let word = |at: usize| words.get(at).copied();
    let is_number = |at: usize, value: &str| {
        let digits = word(at).map(|word| word.trim_start_matches('0'));
        value.strip_prefix("0x").map(|v| v.trim_start_matches('0')) == digits
    };
    if text("product_operation")? == "protected_content_creator_mint" {
        // Only an app's pass has the terms beside it. A file that Creator puts up
        // for sale keeps the plain view.
        let (app, price, copies) = (text("app_name")?, text("price")?, text("copies")?);
        let (channel, currency) = (text("ledger")?, text("pay_token")?);
        let place = |at: usize| usize::from_str_radix(word(at)?, 16).ok();
        // The words that a dynamic argument holds, after its length in bytes.
        let part = |at: usize| {
            let start = place(at)?;
            let first = (start % 32 == 0).then_some(start / 32)?;
            Some((first + 1, place(first)?))
        };
        let (uri, uri_bytes) = part(0)?;
        let uri_words = words
            .get(uri..uri.checked_add(uri_bytes.div_ceil(32))?)?
            .concat();
        let named = hex::decode(uri_words.get(..uri_bytes.checked_mul(2)?)?).ok()?;
        let (sale, sale_bytes) = part(3)?;
        let agrees = selector == SELL_PASSES
            && is_number(1, "0x1")
            && String::from_utf8(named).ok()? == format!("{}/metadata.json", text("token_uri")?)
            && text("token_uri")?.ends_with(&format!("/{app}"))
            && sale_bytes == 96
            && is_number(sale, copies)
            && is_number(sale.checked_add(1)?, price)
            && is_number(sale.checked_add(2)?, currency)
            && text("to")?.eq_ignore_ascii_case(channel)
            && text("value")? == "0x0";
        return agrees.then(|| {
            json!({"step": "sell", "price": price, "copies": copies, "pay_token": currency,
                "channel": channel, "app": app})
        });
    }
    let (seller, price, currency) = (text("seller")?, text("price")?, text("pay_token")?);
    let coin = currency == RUNTIME_CUSTODY_NATIVE_PAY_TOKEN;
    let value = text("value")?;
    let step = match text("product_operation")? {
        "protected_content_purchase_buy" => {
            let agrees = selector == if coin { BUY_WITH_COIN } else { BUY_WITH_TOKEN }
                && words.len() == if coin { 5 } else { 6 }
                && is_number(0, seller)
                && is_number(1, text("ledger")?)
                && is_number(2, text("token_id")?)
                && is_number(3, "0x1")
                && is_number(4, price)
                && (coin || is_number(5, currency))
                && value == if coin { price } else { "0x0" };
            agrees.then_some("buy")?
        }
        "protected_content_purchase_approval" => {
            let agrees = selector == ALLOW_TOKEN
                && words.len() == 2
                && is_number(1, price)
                && text("to")?.eq_ignore_ascii_case(currency)
                && value == "0x0";
            agrees.then_some("allow")?
        }
        _ => return None,
    };
    Some(
        json!({"step": step, "seller": seller, "price": price, "pay_token": currency,
        "app": payload.get("app_name")}),
    )
}

/// Wallet signs the bytes of a hex message, not its letters. They are shown as
/// text only when all of them are text.
fn message_review(message: &str) -> Value {
    let hex = message
        .strip_prefix("0x")
        .or_else(|| message.strip_prefix("0X"));
    let Some(bytes) = hex.and_then(|hex| hex::decode(hex).ok()) else {
        return json!({"kind": "message", "text": message});
    };
    match String::from_utf8(bytes) {
        Ok(text) if !text.is_empty() => json!({"kind": "message", "text": text, "from_hex": true}),
        _ => json!({"kind": "message", "hex": message}),
    }
}

/// The declared fields, in the order they are signed. Whatever else the site
/// put into the data is not signed, so it is not shown as if it were.
fn typed_data_review(data: &Value) -> Option<Value> {
    let types = data.get("types")?.as_object()?;
    let primary = data.get("primaryType")?.as_str()?;
    let mut unsigned = false;
    let mut rows = |name: &str, value: &Value| {
        let mut rows = Vec::new();
        typed_struct_rows(types, name, value, &[], &mut rows, &mut unsigned)?;
        Some(rows)
    };
    let domain = rows("EIP712Domain", data.get("domain")?)?;
    let fields = rows(primary, data.get("message")?)?;
    Some(json!({
        "kind": "typed_data",
        "primary_type": primary,
        "domain": domain,
        "fields": fields,
        "unsigned_fields": unsigned,
    }))
}

fn typed_struct_rows(
    types: &Map<String, Value>,
    name: &str,
    value: &Value,
    path: &[String],
    rows: &mut Vec<Value>,
    unsigned: &mut bool,
) -> Option<()> {
    let value = value.as_object()?;
    let fields = types.get(name)?.as_array()?;
    let mut names = Vec::with_capacity(fields.len());
    for field in fields {
        let field_name = field.get("name")?.as_str()?;
        let field_type = field.get("type")?.as_str()?;
        names.push(field_name);
        let mut path = path.to_vec();
        path.push(field_name.to_string());
        let item = value.get(field_name)?;
        typed_value_rows(types, field_type, item, &path, rows, unsigned)?;
    }
    if fields.is_empty() && !path.is_empty() {
        rows.push(json!({"path": path, "type": name, "value": {}}));
    }
    *unsigned |= value.keys().any(|key| !names.contains(&key.as_str()));
    Some(())
}

fn typed_value_rows(
    types: &Map<String, Value>,
    field_type: &str,
    value: &Value,
    path: &[String],
    rows: &mut Vec<Value>,
    unsigned: &mut bool,
) -> Option<()> {
    // Checked for every value, so data that names one field many times ends here.
    if rows.len() >= MAX_TYPED_DATA_ROWS {
        return None;
    }
    let base = field_type.split('[').next().unwrap_or(field_type);
    let mut leaf = |value: &Value| {
        rows.push(json!({"path": path, "type": field_type, "value": value}));
        Some(())
    };
    if base != field_type {
        let items = value.as_array()?;
        if items.is_empty() {
            return leaf(&json!([]));
        }
        for (index, item) in items.iter().enumerate() {
            let mut path = path.to_vec();
            path.push((index + 1).to_string());
            typed_value_rows(types, base, item, &path, rows, unsigned)?;
        }
        return Some(());
    }
    if types.contains_key(base) {
        return typed_struct_rows(types, base, value, path, rows, unsigned);
    }
    match value {
        Value::String(_) | Value::Bool(_) | Value::Number(_) => leaf(&match value {
            // A page would round a long number, so every number is sent as text.
            Value::Number(number) => json!(number.to_string()),
            value => value.clone(),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADDRESS: &str = "0x1111111111111111111111111111111111111111";

    fn record(intent: &str, payload: Value) -> Value {
        let hash = format!(
            "0x{:x}",
            Sha256::digest(serde_json::to_vec(&payload).unwrap())
        );
        json!({"intent": intent, "address": ADDRESS, "chain_namespace": "eip155:20",
            "payload_hash": hash, "payload": payload})
    }

    fn message(message: &str) -> Value {
        json!({"method": "personal_sign", "address": ADDRESS, "message": message})
    }

    fn payment() -> Value {
        json!({"transaction_type": "eip155_legacy", "chain_id": 20, "from": ADDRESS,
            "to": "0x2222222222222222222222222222222222222222", "value": "0xde0b6b3a7640000",
            "data": "0x", "nonce": "0x7", "gas_limit": "0x5208", "gas_price": "0x3b9aca00"})
    }

    #[test]
    fn a_payment_shows_every_signed_field_or_nothing() {
        let review = managed_signing_review(&record("transaction_intent", payment())).unwrap();
        assert_eq!(review["kind"], "payment");
        for field in ["to", "value", "data", "nonce", "gas_limit", "gas_price"] {
            assert_eq!(review["transaction"][field], payment()[field], "{field}");
            let mut missing = payment();
            missing.as_object_mut().unwrap().remove(field);
            assert!(
                managed_signing_review(&record("transaction_intent", missing)).is_none(),
                "{field}"
            );
        }
        for (field, value) in [
            ("chain_id", json!(1)),
            ("from", json!("0x3333333333333333333333333333333333333333")),
            ("transaction_type", json!("eip1559")),
        ] {
            let mut other = payment();
            other[field] = value;
            assert!(managed_signing_review(&record("transaction_intent", other)).is_none());
        }
        let mut changed = record("transaction_intent", payment());
        changed["payload"]["value"] = json!("0x1");
        assert!(managed_signing_review(&changed).is_none());
        assert!(managed_signing_review(&record("publish_envelope", json!({}))).is_none());
    }

    #[test]
    fn a_purchase_is_explained_only_when_the_instruction_says_the_same() {
        let word = |hex: &str| format!("{:0>64}", hex.trim_start_matches("0x"));
        let (seller, ledger, token) = (
            "0x4444444444444444444444444444444444444444",
            "0x5555555555555555555555555555555555555555",
            "0x6666666666666666666666666666666666666666",
        );
        let price = "0x2386f26fc10000";
        let terms = |stage: &str, pay_token: &str, to: &str, value: &str, data: String| {
            let mut payload = payment();
            for (field, text) in [
                ("seller", seller),
                ("ledger", ledger),
                ("token_id", "0x7"),
                ("price", price),
                ("pay_token", pay_token),
                ("to", to),
                ("value", value),
                ("data", &data),
                ("app_name", "pro-notes"),
                (
                    "product_operation",
                    &format!("protected_content_purchase_{stage}"),
                ),
            ] {
                payload[field] = json!(text);
            }
            payload
        };
        let copy = [seller, ledger, "0x7", "0x1", price].map(word).concat();
        let coin = RUNTIME_CUSTODY_NATIVE_PAY_TOKEN;
        let buy = terms(
            "buy",
            coin,
            ADDRESS,
            price,
            format!("{BUY_WITH_COIN}{copy}"),
        );
        let shown = json!({"step": "buy", "seller": seller, "price": price, "pay_token": coin, "app": "pro-notes"});
        assert_eq!(purchase_review(&buy), Some(shown));
        let data = format!("{BUY_WITH_TOKEN}{copy}{}", word(token));
        let with_token = terms("buy", token, ADDRESS, "0x0", data);
        assert_eq!(purchase_review(&with_token).unwrap()["step"], "buy");
        let data = format!("{ALLOW_TOKEN}{}{}", word(ADDRESS), word(price));
        let allow = terms("approval", token, token, "0x0", data);
        assert_eq!(purchase_review(&allow).unwrap()["step"], "allow");
        for (field, other) in [
            ("seller", ADDRESS),
            ("ledger", ADDRESS),
            ("token_id", "0x8"),
            ("price", "0x1"),
            ("value", "0x1"),
            ("pay_token", token),
            ("product_operation", "protected_content_purchase_approval"),
            ("data", BUY_WITH_COIN),
            ("data", "0x"),
        ] {
            let mut changed = buy.clone();
            changed[field] = json!(other);
            assert_eq!(purchase_review(&changed), None, "{field}");
        }
        for (field, other) in [("to", ADDRESS), ("value", "0x1"), ("price", "0x1")] {
            let mut changed = allow.clone();
            changed[field] = json!(other);
            assert_eq!(purchase_review(&changed), None, "{field}");
        }
        assert_eq!(purchase_review(&payment()), None);
    }

    /// The sale of a pass is shown only when the instruction says the same: the
    /// app, the price, the number, the currency and the channel.
    #[test]
    fn the_sale_of_a_pass_is_shown_only_as_it_is_signed() {
        let word = |hex: &str| format!("{:0>64}", hex.trim_start_matches("0x"));
        let number = |number: usize| format!("{number:064x}");
        let bytes = |hex: String| {
            let padding = "0".repeat((64 - hex.len() % 64) % 64);
            format!("{}{hex}{padding}", number(hex.len() / 2))
        };
        let uri = "elastos-app:did:key:maker/pro-notes";
        let (channel, coin) = (ADDRESS, RUNTIME_CUSTODY_NATIVE_PAY_TOKEN);
        let instruction = |name: &str, kind: usize, sale: [&str; 3]| {
            let name = bytes(hex::encode(format!("{name}/metadata.json")));
            let how = bytes(word("0x9"));
            let sale = bytes(sale.map(word).concat());
            let second = 128 + name.len() / 2;
            let third = second + how.len() / 2;
            let head = [128, kind, second, third].map(number).concat();
            format!("{SELL_PASSES}{head}{name}{how}{sale}")
        };
        let mut sell = payment();
        for (field, text) in [
            ("product_operation", "protected_content_creator_mint"),
            ("app_name", "pro-notes"),
            ("token_uri", uri),
            ("price", "0x5"),
            ("copies", "0x64"),
            ("pay_token", coin),
            ("ledger", channel),
            ("to", channel),
            ("value", "0x0"),
            ("data", &instruction(uri, 1, ["0x64", "0x5", coin])),
        ] {
            sell[field] = json!(text);
        }
        let shown = json!({"step": "sell", "price": "0x5", "copies": "0x64", "pay_token": coin,
            "channel": channel, "app": "pro-notes"});
        assert_eq!(purchase_review(&sell), Some(shown));
        let other = "0x2222222222222222222222222222222222222222";
        let longest = format!("{SELL_PASSES}{}", "f".repeat(64 * 12));
        for (field, text) in [
            ("app_name", "other"),
            ("app_name", "notes"),
            ("token_uri", "elastos-app:did:key:maker/other"),
            ("price", "0x6"),
            ("copies", "0x65"),
            ("pay_token", other),
            ("ledger", other),
            ("to", other),
            ("value", "0x1"),
            ("data", &instruction(uri, 2, ["0x64", "0x5", coin])),
            ("data", &instruction(uri, 1, ["0x5", "0x64", coin])),
            (
                "data",
                &instruction("elastos-app:x/pro-notes", 1, ["0x64", "0x5", coin]),
            ),
            (
                "data",
                &instruction(uri, 1, ["0x64", "0x5", coin]).replacen(SELL_PASSES, "0x47cbeeb5", 1),
            ),
            ("data", SELL_PASSES),
            ("data", &longest),
            ("data", "0x"),
        ] {
            let mut changed = sell.clone();
            changed[field] = json!(text);
            assert_eq!(purchase_review(&changed), None, "{field}: {text}");
        }
        // What Creator puts up for sale is no app, and keeps the plain view.
        sell.as_object_mut().unwrap().remove("app_name");
        assert_eq!(purchase_review(&sell), None);
    }

    #[test]
    fn a_hex_message_is_text_only_when_all_of_it_is_text() {
        let review =
            |text| managed_signing_review(&record("browser_personal_sign", message(text))).unwrap();
        assert_eq!(review("Hello"), json!({"kind": "message", "text": "Hello"}));
        assert_eq!(
            review("0x48c3a9"),
            json!({"kind": "message", "text": "H\u{e9}", "from_hex": true})
        );
        assert_eq!(
            review("0x48ff"),
            json!({"kind": "message", "hex": "0x48ff"})
        );
        assert_eq!(review("0x"), json!({"kind": "message", "hex": "0x"}));
        // Wallet signs these letters as they are.
        assert_eq!(review("0x123"), json!({"kind": "message", "text": "0x123"}));
    }

    #[test]
    fn typed_data_shows_the_signed_fields_and_names_the_rest() {
        let mut data = json!({
            "types": {
                "EIP712Domain": [{"name": "name", "type": "string"}],
                "Permit": [{"name": "to", "type": "Who[]"}, {"name": "amount", "type": "uint256"}],
                "Who": [{"name": "address", "type": "address"}],
            },
            "primaryType": "Permit",
            "domain": {"name": "Shop"},
            "message": {"to": [{"address": ADDRESS}], "amount": 18446744073709551615u64},
        });
        let review = |data: &Value| {
            let payload = json!({"address": ADDRESS, "typed_data_canonical": data.to_string()});
            managed_signing_review(&record("browser_typed_data_sign", payload))
        };
        let shown = review(&data).unwrap();
        assert_eq!(
            shown["fields"],
            json!([
                {"path": ["to", "1", "address"], "type": "address", "value": ADDRESS},
                {"path": ["amount"], "type": "uint256", "value": "18446744073709551615"},
            ])
        );
        assert_eq!(shown["domain"][0]["value"], "Shop");
        assert_eq!(shown["unsigned_fields"], false);

        data["message"]["note"] = json!("nothing is spent");
        let shown = review(&data).unwrap();
        assert_eq!(shown["unsigned_fields"], true);
        assert!(!shown.to_string().contains("nothing is spent"));

        data["message"].as_object_mut().unwrap().remove("amount");
        assert!(review(&data).is_none(), "a missing field cannot be shown");

        // One value named over and over ends at the limit.
        let twice = |name: &str| json!([{"name": "x", "type": name}, {"name": "x", "type": name}]);
        let mut deep = json!({"types": {"EIP712Domain": [], "T20": [{"name": "x", "type": "bool"}]},
            "primaryType": "T0", "domain": {}, "message": true});
        for level in (0..20).rev() {
            deep["types"][format!("T{level}")] = twice(&format!("T{}", level + 1));
            deep["message"] = json!({"x": deep["message"].take()});
        }
        deep["message"] = json!({"x": deep["message"].take()});
        assert!(review(&deep).is_none());
        deep["types"]["T20"] = json!([]);
        let depth = 20;
        let mut empty = json!({});
        for _ in 0..depth {
            empty = json!({ "x": empty });
        }
        deep["message"] = empty;
        assert!(review(&deep).is_none());
    }
}
