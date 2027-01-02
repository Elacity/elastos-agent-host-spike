//! What a payment, a message or a request holds, in words. The sealed Wallet
//! draws these parts and Home's own question draws the same ones, so a person
//! reads the same thing in both places.

use super::*;

/// The parts of what is signed: `{"heading": …}`, `{"warning": …}`,
/// `{"note": …}`, `{"long": …}` or `{"facts": [{"label", "value", "when"?}]}`.
pub(in crate::api) type Parts = Vec<Value>;

/// The text with nothing hidden: a character that a person could not see is
/// written as ⟦U+202E⟧, and a stretch of empty lines or spaces as its count, so
/// it cannot push the rest out of sight.
pub(super) fn visible_text(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    let mut left = text;
    while let Some(ch) = left.chars().next() {
        let rest = left.trim_start_matches(ch);
        let same = left.len() - rest.len();
        if ch == ' ' && same > 8 {
            shown.push_str(&format!("⟦{same} spaces⟧"));
            left = rest;
            continue;
        }
        if ch == '\n' {
            let gap = &left[..left.len() - left.trim_start_matches([' ', '\n']).len()];
            let lines = &gap[..gap.rfind('\n').map_or(1, |end| end + 1)];
            let count = lines.matches('\n').count();
            if count > 2 {
                let what = if lines.contains(' ') {
                    "lines with only spaces"
                } else {
                    "empty lines"
                };
                shown.push_str(&format!("\n⟦{} {what}⟧\n", count - 1));
                left = &left[lines.len()..];
                continue;
            }
            shown.push(ch);
        } else if shows_nothing(ch) {
            shown.push_str(&format!("⟦U+{:04X}⟧", ch as u32));
        } else {
            shown.push(ch);
        }
        left = &left[ch.len_utf8()..];
    }
    shown
}

/// A name on one line.
pub(in crate::api) fn visible_name(name: &str) -> String {
    visible_text(name).replace('\n', "⟦new line⟧")
}

/// Characters that show nothing, look like a plain space, or turn the reading
/// direction, and the opening mark itself, so two different texts never look
/// the same.
fn shows_nothing(ch: char) -> bool {
    if ch == ' ' {
        return false;
    }
    // Rust keeps the list of characters that have no picture of their own.
    // After another letter a combining mark counts as printable, as it should.
    let pair: String = ['a', ch].iter().collect();
    let unprintable = pair.escape_debug().nth(2) == Some('u') && !ch.is_ascii_graphic();
    unprintable
        || ch.is_control()
        || matches!(
            ch,
            '⟦' | '\u{2800}'
                | '\u{034f}'
                | '\u{115f}'
                | '\u{1160}'
                | '\u{17b4}'
                | '\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{ffa0}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

fn fact(label: &str, value: impl Into<String>) -> Value {
    let value: String = value.into();
    json!({"label": label, "value": value})
}

fn chain_name(namespace: &str) -> String {
    match namespace {
        "eip155:1" => "Ethereum".into(),
        "eip155:20" => "Elastos Smart Chain".into(),
        "eip155:8453" => "Base".into(),
        BITCOIN => "Bitcoin".into(),
        other => visible_name(other),
    }
}

fn quantity(transaction: &Value, field: &str) -> Option<u128> {
    let digits = transaction[field].as_str()?.strip_prefix("0x")?;
    u128::from_str_radix(digits, 16).ok()
}

/// The whole amount, to the last digit.
fn exact(units: u128, coin: Option<&str>) -> String {
    let Some(coin) = coin else {
        return format!("{units} of the smallest unit");
    };
    exact_with(units, coin, 18)
}

fn exact_with(units: u128, coin: &str, decimals: usize) -> String {
    let digits = format!("{units:0>width$}", width = decimals + 1);
    let (whole, part) = digits.split_at(digits.len() - decimals);
    let part = part.trim_end_matches('0');
    let point = if part.is_empty() { "" } else { "." };
    format!("{whole}{point}{part} {coin}")
}

fn highest_fee(chain: &str) -> &'static str {
    if chain == "eip155:8453" {
        say!("shared.highest_fee_without_bases_extra_charge")
    } else {
        "Highest fee"
    }
}

/// A fee with the units and the price that make it.
fn fee_of(transaction: &Value, coin: Option<&str>) -> Option<(u128, String)> {
    let limit = quantity(transaction, "gas_limit")?;
    let price = quantity(transaction, "gas_price")?;
    let fee = limit.checked_mul(price)?;
    let text = format!("{} ({limit} units at {price} wei)", exact(fee, coin));
    Some((fee, text))
}

/// What Base takes beside units times price. `None`: nobody asked for it, or
/// it is nothing.
enum Extra {
    Known(u128),
    NotKnown,
}

fn extra_of(review: &Value) -> Option<Option<Extra>> {
    match review.get("extra_fee") {
        None => Some(None),
        Some(Value::Null) => Some(Some(Extra::NotKnown)),
        Some(_) => Some(Some(Extra::Known(quantity(review, "extra_fee")?))),
    }
}

/// What a payment sends and the most that its fee takes, in the smallest unit
/// of its coin. The fee is there only when all of it is known.
pub(super) fn cost(review: &Value) -> Option<(u128, Option<u128>, Option<&'static str>)> {
    let transaction = &review["transaction"];
    let coin = coin(&format!("eip155:{}", transaction["chain_id"].as_u64()?));
    let (fee, _) = fee_of(transaction, coin)?;
    let fee = match extra_of(review)? {
        None => Some(fee),
        Some(Extra::Known(extra)) => fee.checked_add(extra),
        Some(Extra::NotKnown) => None,
    };
    Some((quantity(transaction, "value")?, fee, coin))
}

/// Every field of the payment, or `None` when one of them cannot be read.
pub(super) fn payment(transaction: &Value, from: &str) -> Option<Parts> {
    payment_with(transaction, from, None)
}

fn payment_with(transaction: &Value, from: &str, extra: Option<Extra>) -> Option<Parts> {
    let chain = format!("eip155:{}", transaction["chain_id"].as_u64()?);
    let coin = coin(&chain);
    let (fee, fee_text) = fee_of(transaction, coin)?;
    let to = transaction["to"].as_str()?;
    let data = transaction["data"].as_str()?;
    // What an instruction does to tokens is not in the amount below it.
    let instruction = data != "0x";
    let mut parts = Vec::new();
    if instruction {
        parts.push(json!({"heading": say!("server.instruction_to_a_contract")}));
        parts.push(json!({"warning": say!("server.this_tells_a_contract_to_do_something_it_can")}));
    } else {
        parts.push(json!({"heading": "Payment"}));
    }
    let mut facts = vec![
        fact("To", to),
        fact(
            if instruction {
                "Sent with it"
            } else {
                "Amount"
            },
            exact(quantity(transaction, "value")?, coin),
        ),
        fact("Chain", chain_name(&chain)),
    ];
    // The whole of it stands first. What it is made of stands below.
    if let Some(Extra::Known(extra)) = &extra {
        let whole = exact(fee.checked_add(*extra)?, coin);
        let label = say!("wallet.highest_fee_with_bases_extra_charge");
        facts.push(fact(label, whole));
    }
    facts.push(fact(highest_fee(&chain), fee_text));
    match extra {
        None => {}
        Some(Extra::Known(extra)) => facts.push(fact(
            say!("wallet.bases_extra_charge"),
            format!(
                say!("wallet.coin_amount_twice_of_what_base_asks_now"),
                coinAmount = exact(extra, coin)
            ),
        )),
        Some(Extra::NotKnown) => facts.push(fact(
            say!("wallet.bases_extra_charge"),
            say!("wallet.not_known_home_could_not_look_it_up_so_this"),
        )),
    }
    facts.push(fact("From", from));
    facts.push(fact(
        if instruction {
            "Transaction number"
        } else {
            "Payment number"
        },
        numbered(transaction)?,
    ));
    parts.push(json!({"facts": facts}));
    if instruction {
        parts.push(json!({"heading": say!("server.the_instruction")}));
        parts.push(json!({"long": data}));
    }
    Some(parts)
}

fn numbered(transaction: &Value) -> Option<String> {
    let number = quantity(transaction, "nonce")?;
    Some(format!("{number} (counted by Home for this address)"))
}

const NO_TOKEN: &str = "0x0000000000000000000000000000000000000000";

/// The same price in a request and in Activity, including a payment in tokens.
fn purchase_price(bought: &Value, chain: &str) -> Option<String> {
    let units = quantity(bought, "price")?;
    let token = bought["pay_token"].as_str()?;
    let known = bought["currency"]["symbol"].as_str().zip(
        bought["currency"]["decimals"]
            .as_u64()
            .and_then(|decimals| usize::try_from(decimals).ok())
            .filter(|decimals| *decimals <= 77),
    );
    Some(match known {
        _ if token == NO_TOKEN => exact(units, coin(chain)),
        Some((symbol, decimals)) => exact_with(units, &visible_name(symbol), decimals),
        None => format!(
            say!("wallet.big_int_of_the_smallest_unit_of_pay_token"),
            bigInt = units,
            pay_token = visible_name(token)
        ),
    })
}

/// What Marketplace asks to pay for. Home made this instruction itself and
/// compared it with what stands here, so Wallet can say what it does.
fn purchase(bought: &Value, transaction: &Value, from: &str) -> Option<Parts> {
    let chain = format!("eip155:{}", transaction["chain_id"].as_u64()?);
    let (_, fee_text) = fee_of(transaction, coin(&chain))?;
    let price = purchase_price(bought, &chain)?;
    if bought["step"] == "sell" {
        let app = bought["app"].as_str().filter(|name| !name.is_empty())?;
        let copies = quantity(bought, "copies")?;
        let channel = bought["channel"].as_str()?;
        if copies == 0 || !channel.eq_ignore_ascii_case(transaction["to"].as_str()?) {
            return None;
        }
        return Some(vec![
            json!({"heading":say!("wallet.put_a_pass_up_for_sale")}),
            json!({"note":say!("wallet.this_makes_the_passes_and_offers_them_for")}),
            json!({"facts":[
                fact(say!("wallet.app"),visible_name(app)),
                fact(say!("wallet.price_of_one_pass"),price),
                fact(say!("wallet.number_of_passes"),copies.to_string()),
                fact(say!("wallet.in_the_channel"),channel),
                fact("Chain",chain_name(&chain)),
                fact(highest_fee(&chain),fee_text),
                fact("From",from),
                fact("Transaction number",numbered(transaction)?),
            ]}),
            json!({"heading":say!("server.the_instruction")}),
            json!({"long":transaction["data"].as_str()?}),
        ]);
    }
    if !matches!(bought["step"].as_str(), Some("buy" | "allow")) {
        return None;
    }
    let what = match bought["app"].as_str().filter(|name| !name.is_empty()) {
        Some(app) => format!(
            say!("wallet.one_pass_for_visible_name"),
            visibleName = visible_name(app)
        ),
        None => say!("wallet.access_to_one_item").into(),
    };
    let buys = bought["step"] == "buy";
    let mut parts = vec![json!({"heading": if buys {
        say!("wallet.purchase")
    } else {
        say!("wallet.allow_a_payment")
    }})];
    if !buys {
        let only = say!("wallet.this_only_allows_the_payment_wallet_asks_you");
        parts.push(json!({"note": only}));
    }
    let (pays, at) = if buys {
        (say!("wallet.you_pay"), say!("wallet.through_the_contract"))
    } else {
        (say!("wallet.you_allow"), say!("wallet.at_the_contract"))
    };
    parts.push(json!({"facts": [
        fact(pays, price),
        fact(say!("wallet.receiver"), bought["seller"].as_str()?),
        fact(say!("wallet.you_get"), what),
        fact("Chain", chain_name(&chain)),
        fact(highest_fee(&chain), fee_text),
        fact("From", from),
        fact(at, transaction["to"].as_str()?),
        fact("Transaction number", numbered(transaction)?),
    ]}));
    parts.push(json!({"heading": say!("server.the_instruction")}));
    parts.push(json!({"long": transaction["data"].as_str()?}));
    Some(parts)
}

/// Whether what would be signed could take something away and Wallet cannot
/// say what it does: an instruction to a contract, data for one, or a text
/// that cannot be read. A purchase that Home made itself is explained.
pub(in crate::api) fn could_take_money(review: &Value) -> bool {
    match review["kind"].as_str() {
        Some("payment") => review["transaction"]["data"] != "0x" && !review["purchase"].is_object(),
        Some("message") => {
            let empty = |hex: &str| hex.eq_ignore_ascii_case("0x");
            !review["text"].is_string() && !review["hex"].as_str().is_some_and(empty)
        }
        Some("typed_data") => true,
        _ => false,
    }
}

/// How much a payment sent, on which chain and to whom, in one line.
pub(super) fn sent(review: &Value) -> Option<String> {
    let transaction = &review["transaction"];
    let chain = format!("eip155:{}", transaction["chain_id"].as_u64()?);
    let amount = exact(quantity(transaction, "value")?, coin(&chain));
    let to = transaction["to"].as_str().filter(|to| !to.is_empty())?;
    let on = chain_name(&chain);
    let bought = &review["purchase"];
    if let Some(app) = bought["app"].as_str().filter(|name| !name.is_empty()) {
        let app = visible_name(app);
        let price = purchase_price(bought, &chain)?;
        match bought["step"].as_str()? {
            "buy" => {
                let seller = bought["seller"].as_str()?;
                return Some(format!(
                    say!("wallet.pass_purchase_activity"),
                    app = app,
                    price = price,
                    seller = seller,
                    to = to,
                    chainLabel = on
                ));
            }
            "allow" => {
                return Some(format!(
                    say!("wallet.pass_payment_approval_activity"),
                    app = app,
                    price = price,
                    to = to,
                    chainLabel = on
                ))
            }
            "sell" => {
                return Some(format!(
                    say!("wallet.pass_sale_activity"),
                    app = app,
                    price = price,
                    to = to,
                    chainLabel = on
                ))
            }
            _ => {}
        }
    }
    Some(if transaction["data"] == "0x" {
        format!(
            say!("wallet.amount_on_chain_label_to_to"),
            amount = amount,
            chainLabel = on,
            to = to
        )
    } else {
        format!(
            say!("wallet.instruction_to_the_contract_to_on_chain_label"),
            to = to,
            chainLabel = on,
            amount = amount
        )
    })
}

fn coin(chain: &str) -> Option<&'static str> {
    match chain {
        "eip155:20" => Some("ELA"),
        "eip155:8453" => Some("ETH"),
        _ => None,
    }
}

pub(super) fn short_funds(short: &Value, chain: &str) -> Option<String> {
    let amount = |field| quantity(short, field).map(|units| exact(units, coin(chain)));
    let (balance, mut fee) = (amount("balance")?, amount("highest_fee")?);
    let most = amount("most")?;
    let part = short["extra_fee_unknown"] == true;
    let nothing = quantity(short, "most")? == 0;
    if !part && !nothing {
        return Some(format!(
            say!("server.balance_fee_and_most_to_send"),
            balance = balance,
            fee = fee,
            most = most,
        ));
    }
    if part {
        let more = say!("wallet.and_bases_extra_charge_which_home_could_not");
        fee = format!("{fee} {more}");
    }
    let has = format!(say!("wallet.this_address_has_amount"), amount = balance);
    Some(if nothing {
        format!(
            say!("wallet.has_that_does_not_cover_the_fee_which_can_be_2"),
            has = has,
            fee = fee
        )
    } else {
        format!(
            say!("wallet.has_the_fee_can_be_up_to_fee_so_you_can_send"),
            has = has,
            fee = fee,
            amount = most
        )
    })
}

fn message(review: &Value) -> Option<Parts> {
    let text = review["text"].as_str();
    let shown = text.or_else(|| review["hex"].as_str())?;
    let mut parts = vec![
        json!({"heading": "Message"}),
        json!({"long": visible_text(shown)}),
    ];
    if text.is_none() {
        let empty = shown.eq_ignore_ascii_case("0x");
        let why = if empty {
            say!("server.this_message_is_empty")
        } else {
            say!("server.wallet_cannot_read_this_message")
        };
        parts.push(json!({"warning": why}));
    } else if review["from_hex"] == true {
        parts.push(json!({"note": say!("server.the_site_sent_this_text_as_hex")}));
    }
    Some(parts)
}

fn typed_data(review: &Value) -> Option<Parts> {
    let rows = |fields: &Value| -> Option<Value> {
        let fields = fields.as_array()?.iter().map(|field| {
            let path = field["path"].as_array()?.iter();
            let path: Option<Vec<String>> =
                path.map(|name| name.as_str().map(visible_name)).collect();
            let label = format!(
                "{} ({})",
                path?.join(" › "),
                visible_name(field["type"].as_str()?)
            );
            let value = match &field["value"] {
                Value::Array(_) => "Empty list".into(),
                Value::Object(_) => "Empty".into(),
                Value::Bool(yes) => yes.to_string(),
                Value::String(text) if text.is_empty() => "Empty text".into(),
                Value::String(text) => visible_text(text),
                _ => return None,
            };
            Some(fact(&label, value))
        });
        fields.collect::<Option<Vec<Value>>>().map(Value::Array)
    };
    let name = visible_name(review["primary_type"].as_str()?);
    let mut parts = vec![
        json!({"heading": "Data"}),
        json!({"heading": say!("server.the_site_says_it_is_for")}),
        json!({"facts": rows(&review["domain"])?}),
        json!({"heading": format!(say!("server.the_site_calls_it_name"), name = name)}),
        json!({"facts": rows(&review["fields"])?}),
        json!({"warning": say!("server.signing_can_allow_a_contract_to_move_your")}),
    ];
    if review["unsigned_fields"] == true {
        parts.push(json!({"note": say!("server.the_site_also_sent_details_that_are_not_part")}));
    }
    Some(parts)
}

fn account_access(review: &Value) -> Option<Parts> {
    let chains = review["chain_namespaces"].as_array()?.iter();
    let chains: Option<Vec<String>> = chains.map(|it| it.as_str().map(chain_name)).collect();
    let mut until = fact("Access until", "");
    until["when"] = json!(review["grant_expires_at"].as_u64()?);
    Some(vec![
        json!({"heading": "Address"}),
        json!({"facts": [
            fact("The site can see", "Your wallet address"),
            fact("Address", review["address"].as_str()?),
            fact("Chain", chain_name(review["requested_chain_namespace"].as_str()?)),
            fact("Allowed chains", chains?.join(", ")),
            until,
        ]}),
    ])
}

/// What the person would say yes to, or `None` when a part of it cannot be
/// shown. Home then takes no yes.
pub(in crate::api) fn parts_of(review: &Value, address: &str) -> Option<Parts> {
    match review["kind"].as_str()? {
        "payment" if review["purchase"].is_object() => {
            purchase(&review["purchase"], &review["transaction"], address)
        }
        "payment" => payment_with(&review["transaction"], address, extra_of(review)?),
        "message" => message(review),
        "typed_data" => typed_data(review),
        "account_access" => account_access(review),
        _ => None,
    }
}

/// A refusal in words for a person. One that speaks of Home's inner parts is
/// replaced; the log has it.
pub(super) fn for_a_person(text: &str, otherwise: &str) -> String {
    const INNER: &[&str] = &[
        "schema",
        "projection",
        "provider",
        "adapter",
        "capability",
        "affordance",
        "runtime",
        "launch",
        "hostcall",
        "request failed",
        "unauthorized",
        "forbidden",
        "network",
        "internet",
        "carrier",
        "principal",
        "capsule",
        "namespace",
        "gateway",
        "engine_",
        "step-up",
        "nonce",
    ];
    let text = text.trim();
    let lower = text.to_lowercase();
    let inner = INNER.iter().any(|word| lower.contains(word))
        || text
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .any(|word| {
                word == "DID"
                    || (word.len() == 3
                        && word.parse().is_ok_and(|it: u16| (400..600).contains(&it)))
            });
    if text.is_empty() || inner || text.starts_with(['{', '[']) {
        if !text.is_empty() {
            tracing::warn!("wallet request refused: {text}");
        }
        return otherwise.into();
    }
    text.chars().take(600).collect()
}

/// Who asks for it, in front of what is asked.
pub(in crate::api) fn who_asks(request: &Value) -> Parts {
    let site = request["requesting_origin"]
        .as_str()
        .filter(|_| request["capsule_id"] == "browser");
    let mut facts = vec![match site {
        Some(site) => json!({"label": say!("server.site_in_browser"), "value": site}),
        None => json!({"label": "App", "value": request["requesting_app_name"]}),
    }];
    if request["intent"] != "browser_account_access" {
        if let Some(address) = request["address"]
            .as_str()
            .filter(|address| !address.is_empty())
        {
            facts.push(json!({"label": say!("server.signs_with"), "value": address}));
        }
    }
    vec![json!({"facts": facts})]
}

pub(super) fn about(account: &SystemWalletAccountSummary) -> Value {
    let mut facts = vec![json!({"label": "Address", "value": account.address})];
    let name = account
        .label
        .as_deref()
        .or(account.wallet_display_name.as_deref());
    if let Some(name) = name
        .map(visible_name)
        .filter(|name| !name.trim().is_empty())
    {
        facts.insert(0, json!({"label": "Name", "value": name}));
    }
    json!({"facts": facts})
}

/// The square to scan, one text of `0` and `1` for each line.
pub(super) fn receive_code(address: &str) -> Option<Vec<String>> {
    let odd = |ch: char| ch.is_control() || ch.is_whitespace();
    if address.is_empty() || address.len() > 256 || address.chars().any(odd) {
        return None;
    }
    let code = qrcodegen::QrCode::encode_text(address, qrcodegen::QrCodeEcc::Medium).ok()?;
    let line = |y| {
        (0..code.size())
            .map(|x| if code.get_module(x, y) { '1' } else { '0' })
            .collect()
    };
    Some((0..code.size()).map(line).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TO: &str = "0x2222222222222222222222222222222222222222";
    const FROM: &str = "0x1111111111111111111111111111111111111111";

    fn transaction() -> Value {
        json!({"chain_id": 20, "from": FROM, "to": TO, "value": "0xde0b6b3a7640001", "data": "0x",
            "nonce": "0x7", "gas_limit": "0x5208", "gas_price": "0x3b9aca00"})
    }

    fn all(parts: &Parts) -> String {
        json!(parts).to_string()
    }

    #[test]
    fn nothing_in_a_text_is_out_of_sight() {
        for (text, shown) in [
            ("Hello\nworld", "Hello\nworld"),
            (
                "caf\u{e9} cafe\u{301} \u{939}\u{93f}\u{928}",
                "caf\u{e9} cafe\u{301} \u{939}\u{93f}\u{928}",
            ),
            ("a\u{202e}b", "a⟦U+202E⟧b"),
            ("a\tb\rc", "a⟦U+0009⟧b⟦U+000D⟧c"),
            ("a\u{a0}b\u{2003}c", "a⟦U+00A0⟧b⟦U+2003⟧c"),
            ("\u{200b}\u{feff}", "⟦U+200B⟧⟦U+FEFF⟧"),
            (
                "\u{3164}\u{2800}\u{fe0f}\u{e0041}",
                "⟦U+3164⟧⟦U+2800⟧⟦U+FE0F⟧⟦U+E0041⟧",
            ),
            ("⟦U+202E⟧", "⟦U+27E6⟧U+202E⟧"),
            ("a\n\nb", "a\n\nb"),
            ("a\n\n\n\n\nb", "a\n⟦4 empty lines⟧\nb"),
            ("a\n  \n \n\nb", "a\n⟦3 lines with only spaces⟧\nb"),
            ("a\n\n\n  b", "a\n⟦2 empty lines⟧\n  b"),
            ("a        b", "a        b"),
            ("a         b", "a⟦9 spaces⟧b"),
            ("\"quoted\" \\ 'back'", "\"quoted\" \\ 'back'"),
            ("", ""),
        ] {
            assert_eq!(visible_text(text), shown, "{text:?}");
        }
        assert_eq!(
            visible_name("Shop\nPay nothing"),
            "Shop⟦new line⟧Pay nothing"
        );
    }

    #[test]
    fn the_fee_on_base_excludes_its_extra_charge() {
        let mut base = transaction();
        base["chain_id"] = json!(8453);
        let parts = payment(&base, FROM).unwrap();
        assert_eq!(
            parts[1]["facts"][3]["label"],
            "Highest fee, without Base's extra charge"
        );
        assert_eq!(
            payment(&transaction(), FROM).unwrap()[1]["facts"][3]["label"],
            "Highest fee"
        );
    }

    fn values(parts: &Parts) -> Vec<(String, String)> {
        let facts = parts.iter().filter_map(|part| part["facts"].as_array());
        let text = |value: &Value| value.as_str().unwrap().to_string();
        facts
            .flatten()
            .map(|fact| (text(&fact["label"]), text(&fact["value"])))
            .collect()
    }

    #[test]
    fn what_base_takes_beside_the_gas_is_shown_or_said_to_be_unknown() {
        let mut base = transaction();
        base["chain_id"] = json!(8453);
        let review = |extra: Value| {
            let mut review = json!({"kind": "payment", "transaction": base});
            if extra != "none" {
                review["extra_fee"] = extra;
            }
            review
        };
        // 21000 units at 1 gwei, and 4 gwei on top.
        let known = review(json!("0xee6b2800"));
        let shown = values(&parts_of(&known, FROM).unwrap());
        let of = |label: &str| {
            let found = shown.iter().find(|(name, _)| name == label);
            found
                .unwrap_or_else(|| panic!("{label}: {shown:?}"))
                .1
                .clone()
        };
        assert_eq!(
            of("Highest fee, with Base's extra charge"),
            "0.000021004 ETH"
        );
        assert_eq!(
            of("Highest fee, without Base's extra charge"),
            "0.000021 ETH (21000 units at 1000000000 wei)"
        );
        assert!(of("Base's extra charge").starts_with("0.000000004 ETH (twice"));
        assert_eq!(
            cost(&known),
            Some((
                1_000_000_000_000_000_001,
                Some(21_004_000_000_000),
                Some("ETH")
            ))
        );
        // Nobody knows it: that is said, and no sum pretends to be the whole.
        let unknown = review(Value::Null);
        let words = all(&parts_of(&unknown, FROM).unwrap());
        assert!(words.contains("so this payment can cost more than the fee above"));
        assert!(!words.contains("with Base's extra charge"));
        assert_eq!(cost(&unknown).unwrap().1, None);
        // Something that cannot be read is not left out.
        assert!(parts_of(&review(json!("much")), FROM).is_none());
        let plain = all(&parts_of(&review(json!("none")), FROM).unwrap());
        assert!(!plain.contains("twice"));
    }

    #[test]
    fn a_sale_needs_its_own_terms_instead_of_a_seller() {
        let mut review = json!({"kind":"payment","transaction":transaction(),"purchase":{
            "step":"sell","app":"notes","price":"0x2386f26fc10000","copies":"0x3e8",
            "channel":TO,"pay_token":NO_TOKEN}});
        review["transaction"]["data"] = json!("0xa9059cbb");
        review["transaction"]["value"] = json!("0x0");
        let shown = parts_of(&review, FROM).unwrap();
        assert_eq!(shown[0]["heading"], "Put a pass up for sale");
        let facts = values(&shown);
        for (key, value) in [
            ("App", "notes"),
            ("Price of one pass", "0.01 ELA"),
            ("Number of passes", "1000"),
            ("In the channel", TO),
            ("From", FROM),
        ] {
            assert!(facts.contains(&(key.into(), value.into())));
        }
        assert_eq!(shown.last().unwrap(), &json!({"long":"0xa9059cbb"}));
        for key in ["app", "price", "copies", "channel", "pay_token", "step"] {
            let mut missing = review.clone();
            missing["purchase"][key] = Value::Null;
            assert!(parts_of(&missing, FROM).is_none(), "{key}");
        }
    }

    #[test]
    fn a_purchase_says_who_gets_how_much_for_what() {
        let mut review = json!({"kind": "payment", "transaction": transaction(), "purchase": {
            "step": "buy", "seller": TO, "price": "0x2386f26fc10000", "pay_token": NO_TOKEN,
            "app": "Pro\u{202e} Notes"}});
        review["transaction"]["data"] = json!("0xa9059cbb");
        let words = |review: &Value| {
            let parts = parts_of(review, FROM).unwrap();
            assert_eq!(parts.last().unwrap(), &json!({"long": "0xa9059cbb"}));
            (parts[0]["heading"].clone(), values(&parts), all(&parts))
        };
        let (heading, facts, _) = words(&review);
        assert_eq!(heading, "Purchase");
        let pair = |label: &str, value: &str| (label.to_string(), value.to_string());
        assert_eq!(facts[0], pair("You pay", "0.01 ELA"));
        assert_eq!(facts[1], pair("Receiver", TO));
        assert_eq!(facts[2], pair("You get", "One pass for Pro⟦U+202E⟧ Notes"));
        // The first step only allows it, and says so.
        let token = "0x6666666666666666666666666666666666666666";
        review["purchase"]["step"] = json!("allow");
        review["purchase"]["pay_token"] = json!(token);
        review["purchase"]["app"] = Value::Null;
        let (heading, facts, all) = words(&review);
        assert_eq!(heading, "Allow a payment");
        assert!(all.contains("Wallet asks you once more before you pay."));
        let raw = format!("10000000000000000 of the smallest unit of {token}");
        assert_eq!(facts[0], pair("You allow", &raw));
        assert_eq!(facts[2], pair("You get", "Access to one item"));
        // A currency that this Home knows has its own number of digits.
        review["purchase"]["currency"] = json!({"symbol": "USDC", "decimals": 6});
        review["purchase"]["price"] = json!("0x4c4b40");
        assert_eq!(words(&review).1[0], pair("You allow", "5 USDC"));
        review["purchase"]["price"] = json!("0x1");
        assert_eq!(words(&review).1[0], pair("You allow", "0.000001 USDC"));
        for field in ["seller", "price", "pay_token"] {
            let mut odd = review.clone();
            odd["purchase"][field] = Value::Null;
            assert!(parts_of(&odd, FROM).is_none(), "{field}");
        }
    }

    #[test]
    fn what_could_take_money_is_known_by_what_it_is() {
        let payment = |data: &str| {
            let mut transaction = transaction();
            transaction["data"] = json!(data);
            json!({"kind": "payment", "transaction": transaction})
        };
        let mut purchase = payment("0xa9059cbb");
        purchase["purchase"] = json!({"step": "buy"});
        for (review, danger) in [
            (payment("0x"), false),
            (payment("0xa9059cbb"), true),
            (purchase, false),
            (json!({"kind": "message", "text": "Hello"}), false),
            (json!({"kind": "message", "hex": "0X"}), false),
            (json!({"kind": "message", "hex": "0x48ff"}), true),
            (json!({"kind": "typed_data"}), true),
            (json!({"kind": "account_access"}), false),
        ] {
            assert_eq!(could_take_money(&review), danger, "{review}");
        }
    }

    #[test]
    fn a_payment_that_cannot_be_paid_says_what_is_missing() {
        let short = |most: &str, unknown: bool| {
            let short = json!({"balance": "0xde0b6b3a7640000", "highest_fee": "0x1319718a5000",
                "most": most, "extra_fee_unknown": unknown});
            short_funds(&short, "eip155:8453").unwrap()
        };
        let most = "0xde0a39a35d9b000";
        assert_eq!(
            short(most, false),
            "You have 1 ETH. The fee can be up to 0.000021 ETH. You can send up to 0.999979 ETH."
        );
        assert_eq!(
            short(most, true),
            "This address has 1 ETH. The fee can be up to 0.000021 ETH and Base's extra charge, \
which Home could not look up, so you can send less than 0.999979 ETH."
        );
        assert_eq!(
            short("0x0", false),
            "This address has 1 ETH. That does not cover the fee, which can be up to 0.000021 ETH."
        );
    }

    #[test]
    fn activity_names_the_pass_price_even_when_the_contract_takes_zero_native_coins() {
        let mut review = json!({"kind":"payment","transaction":transaction(),
            "purchase":{"app":"notes","step":"buy","price":"0x4c4b40","seller":FROM,
                "pay_token":TO,"currency":{"symbol":"USDC","decimals":6}}});
        review["transaction"]["value"] = json!("0x0");
        review["transaction"]["data"] = json!("0x1234");
        let line = sent(&review).unwrap();
        for word in ["notes", "5 USDC", FROM, TO, "Elastos Smart Chain"] {
            assert!(line.contains(word), "{word}: {line}");
        }
        assert!(!line.contains("0 ELA"));
        review["purchase"]["step"] = json!("allow");
        assert!(sent(&review)
            .unwrap()
            .starts_with("Payment approval for notes · 5 USDC"));
        review["purchase"]["step"] = json!("sell");
        assert!(sent(&review)
            .unwrap()
            .starts_with("Sale of passes for notes · 5 USDC each"));
    }

    #[test]
    fn a_sent_payment_is_one_line() {
        let mut review = json!({"kind": "payment", "transaction": transaction()});
        assert_eq!(
            sent(&review).unwrap(),
            format!("1.000000000000000001 ELA on Elastos Smart Chain to {TO}")
        );
        review["transaction"]["data"] = json!("0xa9059cbb");
        assert!(sent(&review)
            .unwrap()
            .starts_with(&format!("Instruction to the contract {TO} on Elastos")));
        review["transaction"]["to"] = json!("");
        assert_eq!(sent(&review), None);
    }

    #[test]
    fn a_payment_is_shown_to_the_last_digit_or_not_at_all() {
        let parts = payment(&transaction(), FROM).unwrap();
        assert_eq!(parts.len(), 2);
        let words = all(&parts);
        for text in [
            TO,
            FROM,
            "1.000000000000000001 ELA",
            "Elastos Smart Chain",
            "0.000021 ELA (21000 units at 1000000000 wei)",
            "7 (counted by Home for this address)",
        ] {
            assert!(words.contains(text), "{text}: {words}");
        }
        assert!(!words.contains("Instruction"));
        for field in [
            "chain_id",
            "to",
            "value",
            "data",
            "nonce",
            "gas_limit",
            "gas_price",
        ] {
            let mut missing = transaction();
            missing.as_object_mut().unwrap().remove(field);
            assert!(payment(&missing, FROM).is_none(), "{field}");
        }
        let mut other = transaction();
        other["value"] = json!(format!("0x{}", "f".repeat(64)));
        assert!(
            payment(&other, FROM).is_none(),
            "an amount that cannot be read is not shown"
        );
        other = transaction();
        other["chain_id"] = json!(1);
        assert!(all(&payment(&other, FROM).unwrap())
            .contains("1000000000000000001 of the smallest unit"));
    }

    #[test]
    fn an_instruction_is_named_before_its_amount() {
        let mut call = transaction();
        call["data"] = json!("0xa9059cbb");
        let parts = payment(&call, FROM).unwrap();
        assert_eq!(parts[0], json!({"heading": "Instruction to a contract"}));
        assert!(parts[1]["warning"]
            .as_str()
            .unwrap()
            .contains("It can move your tokens."));
        assert_eq!(parts.last().unwrap(), &json!({"long": "0xa9059cbb"}));
        assert_eq!(parts[2]["facts"][1]["label"], "Sent with it");
    }

    #[test]
    fn messages_and_data_show_every_word() {
        let shown = |review: Value| parts_of(&review, FROM);
        let parts =
            shown(json!({"kind": "message", "text": "Pay\u{202e}", "from_hex": true})).unwrap();
        assert_eq!(parts[1], json!({"long": "Pay⟦U+202E⟧"}));
        assert_eq!(parts[2]["note"], "The site sent this text as hex.");
        let parts = shown(json!({"kind": "message", "hex": "0x48ff"})).unwrap();
        assert_eq!(parts[2]["warning"], "Wallet cannot read this message.");
        let parts = shown(json!({"kind": "message", "hex": "0x"})).unwrap();
        assert_eq!(parts[2]["warning"], "This message is empty.");

        let data = json!({"kind": "typed_data", "primary_type": "Per\nmit", "unsigned_fields": true,
        "domain": [{"path": ["name"], "type": "string", "value": "Shop"}],
        "fields": [
            {"path": ["to", "1"], "type": "address", "value": TO},
            {"path": ["note"], "type": "string", "value": ""},
            {"path": ["all"], "type": "bool", "value": true},
            {"path": ["list"], "type": "uint256[]", "value": []},
            {"path": ["none"], "type": "Nothing", "value": {}},
        ]});
        let parts = shown(data.clone()).unwrap();
        assert_eq!(parts[3]["heading"], "The site calls it: Per⟦new line⟧mit");
        assert_eq!(
            parts[4]["facts"],
            json!([
                {"label": "to › 1 (address)", "value": TO},
                {"label": "note (string)", "value": "Empty text"},
                {"label": "all (bool)", "value": "true"},
                {"label": "list (uint256[])", "value": "Empty list"},
                {"label": "none (Nothing)", "value": "Empty"},
            ])
        );
        assert!(all(&parts).contains("Signing can allow a contract to move your tokens."));
        assert!(all(&parts).contains("not part of what you sign"));
        let mut odd = data;
        odd["fields"][0]["value"] = Value::Null;
        assert!(
            shown(odd).is_none(),
            "a field that cannot be read is not left out"
        );
        for unknown in [
            json!({"kind": "something"}),
            json!({}),
            json!({"kind": "message"}),
        ] {
            assert!(shown(unknown).is_none());
        }
    }

    #[test]
    fn address_sharing_names_the_end_of_it() {
        let parts = parts_of(
            &json!({"kind": "account_access", "address": FROM, "requested_chain_namespace": "eip155:20",
                "chain_namespaces": ["eip155:20", "eip155:8453"], "grant_expires_at": 1_700_000_000}),
            FROM,
        );
        let facts = parts.unwrap()[1]["facts"].clone();
        assert_eq!(facts[3]["value"], "Elastos Smart Chain, Base");
        assert_eq!(
            facts[4],
            json!({"label": "Access until", "value": "", "when": 1_700_000_000})
        );
    }

    #[test]
    fn a_refusal_speaks_to_a_person() {
        let otherwise = "Home could not do this.";
        for inner in [
            "Wallet provider response failed: x",
            "request failed: 500",
            "error 503 from host",
            "",
            "{\"code\":\"x\"}",
            "invalid launch token",
            "Carrier is away",
            "no DID",
        ] {
            assert_eq!(for_a_person(inner, otherwise), otherwise, "{inner}");
        }
        for plain in [
            "Enter a name.",
            "This request changed. Review it again before you approve it.",
        ] {
            assert_eq!(for_a_person(plain, otherwise), plain);
        }
    }
}
