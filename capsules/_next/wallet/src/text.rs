//! Numbers, addresses and names as a person reads them.

use std::collections::BTreeMap;

use serde::Deserialize;

pub const ESC: &str = "eip155:20";
pub const BASE: &str = "eip155:8453";
pub const BITCOIN: &str = "bip122:000000000019d6689c085ae165831e93";
/// The chains Wallet reads balances on, in the order it lists them.
pub const CHAINS: [Chain; 3] = [
    Chain {
        namespace: ESC,
        name: "Elastos Smart Chain",
        coin: "ELA",
        decimals: 18,
    },
    Chain {
        namespace: BASE,
        name: "Base",
        coin: "ETH",
        decimals: 18,
    },
    Chain {
        namespace: BITCOIN,
        name: "Bitcoin",
        coin: "BTC",
        decimals: 8,
    },
];
pub const HIDDEN: &str = "••••••";
pub const NOTHING_YET: &str = "$—,———";

pub struct Chain {
    pub namespace: &'static str,
    pub name: &'static str,
    pub coin: &'static str,
    pub decimals: u32,
}

pub fn chain(namespace: &str) -> Option<&'static Chain> {
    CHAINS.iter().find(|chain| chain.namespace == namespace)
}

pub fn is_evm(namespace: &str) -> bool {
    namespace == "eip155" || namespace.starts_with("eip155:")
}

pub fn chain_name(namespace: &str) -> String {
    match (chain(namespace), namespace) {
        (Some(chain), _) => chain.name.into(),
        (None, "eip155:1") => "Ethereum".into(),
        (None, "") => "Unknown chain".into(),
        (None, other) => cut(other, 64),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
pub struct Price {
    pub usd: f64,
    #[serde(default, rename = "change24h")]
    pub change: f64,
}

pub type Prices = BTreeMap<String, Price>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Currency {
    #[default]
    Usd,
    Btc,
    Ela,
}

impl Currency {
    pub const ALL: [Self; 3] = [Self::Usd, Self::Btc, Self::Ela];

    pub fn key(self) -> &'static str {
        match self {
            Self::Usd => "usd",
            Self::Btc => "btc",
            Self::Ela => "ela",
        }
    }

    pub fn named(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|currency| currency.key() == key)
    }
}

/// `1234567.5` with `digits` 6 is `1,234,567.5`. Zeros at the end go, and a
/// little is never called nothing.
pub fn number(value: f64, digits: usize) -> String {
    if !value.is_finite() {
        return "0".into();
    }
    let scale = 10f64.powi(digits as i32);
    if value > 0.0 && value < 1.0 / scale {
        return format!("less than {:.digits$}", 1.0 / scale);
    }
    let scaled = value * scale;
    // A number too large for the scaling has no such digits either.
    let value = if scaled.is_finite() {
        scaled.round() / scale
    } else {
        value
    };
    let text = format!("{value:.digits$}");
    let (sign, text) = text
        .strip_prefix('-')
        .map_or(("", text.as_str()), |rest| ("-", rest));
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    let part = part.trim_end_matches('0');
    let whole = grouped(whole);
    let sign = if whole == "0" && part.is_empty() {
        ""
    } else {
        sign
    };
    if part.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{part}")
    }
}

fn grouped(digits: &str) -> String {
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

pub fn money(usd: f64, currency: Currency, prices: &Prices) -> String {
    if !usd.is_finite() {
        return "—".into();
    }
    let price = |coin: &str| {
        prices
            .get(coin)
            .map(|price| price.usd)
            .filter(|usd| *usd > 0.0)
    };
    match currency {
        Currency::Ela => price("ELA").map_or("—".into(), |price| {
            format!("{} ELA", number(usd / price, 4))
        }),
        Currency::Btc => price("BTC").map_or("—".into(), |price| {
            let coins = usd / price;
            format!("₿ {}", number(coins, if coins < 0.001 { 6 } else { 4 }))
        }),
        // A few coins are not nothing.
        Currency::Usd if usd > 0.0 && usd < 0.01 => "< $0.01".into(),
        Currency::Usd if usd > 1000.0 => format!("${}", number(usd, 0)),
        Currency::Usd => {
            let cents = (usd * 100.0).round() / 100.0;
            format!(
                "${}.{:02}",
                grouped(&format!("{:.0}", cents.trunc())),
                (cents.fract() * 100.0).round()
            )
        }
    }
}

/// The amount of a coin, from its smallest unit, as near as a number comes.
/// What a person sends is written by `exact`.
pub fn coins(units: u128, decimals: u32) -> f64 {
    exact(units, decimals).parse().unwrap_or(0.0)
}

/// The amount to its last digit: `0.0000001`, never rounded.
pub fn exact(units: u128, decimals: u32) -> String {
    let scale = 10u128.pow(decimals);
    let part = format!("{:0width$}", units % scale, width = decimals as usize);
    let part = part.trim_end_matches('0');
    let point = if part.is_empty() { "" } else { "." };
    format!("{}{point}{part}", units / scale)
}

/// The amount as Home reads it, such as `0.5`, or what is wrong with it. A
/// comma counts as a point, unless it can part thousands, as in `1,234`.
pub fn typed_amount(text: &str, decimals: u32) -> Result<String, String> {
    let text = text.trim();
    let parts: Vec<&str> = text.split(['.', ',']).collect();
    let digits = |part: &&str| part.bytes().all(|byte| byte.is_ascii_digit());
    if text.is_empty() || parts.len() > 2 || !parts.iter().all(digits) {
        return Err("Enter an amount, such as 0.5. It has only digits and one point.".into());
    }
    let (whole, part) = (parts[0], parts.get(1).copied().unwrap_or(""));
    let thousands = (1..=3).contains(&whole.len()) && !whole.starts_with('0') && part.len() == 3;
    if text.contains(',') && thousands {
        return Err(format!(
            "Enter this amount as {whole}{part} or as {whole}.{part}. Wallet cannot tell which one you mean."
        ));
    }
    let amount = text.replace(',', ".");
    if !is_amount(&amount) {
        return Err("Enter an amount, such as 0.5. It has to be more than zero.".into());
    }
    if part.len() > decimals as usize {
        return Err(format!(
            "This amount is too fine. The coin has at most {decimals} digits after the point."
        ));
    }
    // Home counts in 128 bits.
    let units = format!("{whole}{part:0<width$}", width = decimals as usize);
    if units.trim_start_matches('0').parse::<u128>().is_err() {
        return Err("This amount is too large.".into());
    }
    let whole = if whole.is_empty() { "0" } else { whole };
    let point = if part.is_empty() { "" } else { "." };
    Ok(format!("{whole}{point}{part}"))
}

pub fn short(address: &str) -> String {
    let letters: Vec<char> = address.trim().chars().collect();
    match letters.len() {
        0 => "address".into(),
        1..=13 => letters.into_iter().collect(),
        count => {
            let start: String = letters[..6].iter().collect();
            let end: String = letters[count - 4..].iter().collect();
            format!("{start}…{end}")
        }
    }
}

/// A name on one line, without anything that shows nothing.
pub fn clean(name: &str) -> String {
    name.chars()
        .filter(|it| !it.is_control())
        .collect::<String>()
        .trim()
        .into()
}

/// At most `most` bytes, cut between two letters.
pub fn cut(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.into();
    }
    let mut end = most - '…'.len_utf8();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// Whether `to` can be an address of this chain. Home checks it again.
pub fn is_address(to: &str, namespace: &str) -> bool {
    if is_evm(namespace) {
        let digits = to.strip_prefix("0x").unwrap_or_default();
        return digits.len() == 40 && digits.bytes().all(|byte| byte.is_ascii_hexdigit());
    }
    if namespace.starts_with("bip122:") {
        let rest = ["bc1", "1", "3"]
            .iter()
            .find_map(|start| to.strip_prefix(start));
        return rest.is_some_and(|rest| {
            (20..=90).contains(&rest.len())
                && rest
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() && !b"IO".contains(&byte))
        });
    }
    to.len() > 3
}

/// Whether this can be an amount: digits with at most one point, and not zero.
pub fn is_amount(amount: &str) -> bool {
    let (whole, part) = amount.split_once('.').unwrap_or((amount, ""));
    let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    digits(whole) && digits(part) && amount.bytes().any(|byte| (b'1'..=b'9').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prices() -> Prices {
        [("ELA", 2.0), ("BTC", 100_000.0), ("ETH", 4_000.0)]
            .map(|(coin, usd)| (coin.to_string(), Price { usd, change: 0.0 }))
            .into()
    }

    #[test]
    fn numbers_have_groups_and_no_zeros_at_the_end() {
        for (value, digits, text) in [
            (0.0, 6, "0"),
            (1.5, 6, "1.5"),
            (1234567.0, 6, "1,234,567"),
            (0.1234567, 6, "0.123457"),
            (999.9999999, 6, "1,000"),
            (-0.0000001, 6, "0"),
            (-12.5, 2, "-12.5"),
            (f64::NAN, 6, "0"),
        ] {
            assert_eq!(number(value, digits), text, "{value}");
        }
        assert_eq!(number(1e300, 6).matches(',').count(), 100);
    }

    #[test]
    fn money_follows_the_chosen_currency() {
        let prices = prices();
        let usd = |value| money(value, Currency::Usd, &prices);
        assert_eq!(usd(0.0), "$0.00");
        assert_eq!(usd(12.3), "$12.30");
        assert_eq!(usd(999.999), "$1,000.00");
        assert_eq!(usd(1000.0), "$1,000.00");
        assert_eq!(usd(1234.56), "$1,235");
        assert_eq!(money(10.0, Currency::Ela, &prices), "5 ELA");
        assert_eq!(money(50_000.0, Currency::Btc, &prices), "₿ 0.5");
        assert_eq!(money(1.0, Currency::Btc, &prices), "₿ 0.00001");
        // Without its price a currency is unknown, never zero.
        assert_eq!(money(1.0, Currency::Btc, &Prices::new()), "—");
        assert_eq!(money(f64::INFINITY, Currency::Usd, &prices), "—");
    }

    #[test]
    fn the_smallest_units_become_coins() {
        assert_eq!(coins(1_500_000_000_000_000_000, 18), 1.5);
        assert_eq!(coins(1, 18), 1e-18, "one unit is not nothing");
        assert_eq!(coins(1_000_000, 18), 0.000_000_000_001);
        assert_eq!(coins(12_345_678, 8), 0.123_456_78);
        assert_eq!(coins(0, 8), 0.0);
        assert!(coins(u128::MAX, 18) > 3e20);
        for (units, text) in [
            (0, "0"),
            (1, "0.000000000000000001"),
            (999_999_900_000_000_000, "0.9999999"),
            (1_000_000_000_000_000_000, "1"),
        ] {
            assert_eq!(exact(units, 18), text);
        }
    }

    #[test]
    fn a_little_is_never_called_nothing() {
        assert_eq!(number(0.000_000_1, 6), "less than 0.000001");
        assert_eq!(number(0.000_001, 6), "0.000001");
        assert_eq!(number(0.0, 6), "0");
        let prices = prices();
        assert_eq!(money(0.004, Currency::Usd, &prices), "< $0.01");
        assert_eq!(
            money(0.000_1, Currency::Ela, &prices),
            "less than 0.0001 ELA"
        );
        assert_eq!(money(0.001, Currency::Btc, &prices), "₿ less than 0.000001");
    }

    #[test]
    fn an_amount_is_taken_only_when_it_is_clear() {
        for (text, amount) in [
            (" 0.5 ", "0.5"),
            ("0,5", "0.5"),
            (".5", "0.5"),
            ("5.", "5"),
            ("1234,5", "1234.5"),
            ("0,125", "0.125"),
            ("1.234", "1.234"),
            ("1234,567", "1234.567"),
            ("340282366920938463463", "340282366920938463463"),
        ] {
            assert_eq!(typed_amount(text, 18).as_deref(), Ok(amount), "{text}");
        }
        for (text, why) in [
            ("", "such as 0.5"),
            ("0", "more than zero"),
            ("0,000", "more than zero"),
            ("1,234", "as 1234 or as 1.234"),
            ("12,000", "as 12000 or as 12.000"),
            ("1,234.5", "only digits and one point"),
            ("1 000", "only digits"),
            ("1e3", "only digits"),
            ("-1", "only digits"),
            ("٠٫٥", "only digits"),
            ("0.1234567890123456789", "at most 18 digits"),
            ("340282366920938463464", "too large"),
            ("99999999999999999999999999999999999999999999", "too large"),
        ] {
            let said = typed_amount(text, 18).unwrap_err();
            assert!(
                said.contains(why) && said.contains("amount"),
                "{text}: {said}"
            );
        }
    }

    #[test]
    fn addresses_are_short_and_whole_letters() {
        assert_eq!(
            short("0x1111111111111111111111111111111111112222"),
            "0x1111…2222"
        );
        assert_eq!(short("short"), "short");
        assert_eq!(short(""), "address");
        assert_eq!(short(&"é".repeat(40)).chars().count(), 11);
        assert_eq!(cut("éééé", 6), "é…");
    }

    #[test]
    fn only_an_address_of_the_chain_goes_on() {
        let evm = "0x1111111111111111111111111111111111111111";
        assert!(is_address(evm, ESC) && is_address(evm, BASE));
        assert!(!is_address(&evm[..41], ESC));
        assert!(!is_address(
            "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq",
            ESC
        ));
        assert!(is_address(
            "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq",
            BITCOIN
        ));
        assert!(!is_address(evm, BITCOIN));
        assert!(!is_address("", BITCOIN));
        for (amount, good) in [
            ("1", true),
            ("0.5", true),
            (".5", true),
            ("5.", true),
            ("", false),
            (".", false),
            ("0", false),
            ("0.00", false),
            ("-1", false),
            ("1e3", false),
            ("1.2.3", false),
            ("1,5", false),
        ] {
            assert_eq!(is_amount(amount), good, "{amount}");
        }
    }
}
