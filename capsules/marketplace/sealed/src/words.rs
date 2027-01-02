//! Numbers and names as a person reads them. Amounts stay whole numbers in
//! text from the first digit to the last: no price is ever rounded.

/// A name or a text that somebody outside this Home wrote. Marks that turn the
/// direction of the words around them become a visible sign.
pub fn outside(text: &str) -> String {
    let mark = |ch: char| matches!(ch, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let clean = |ch: char| match ch {
        '\n' | '\t' => ' ',
        ch if mark(ch) => '\u{fffd}',
        ch => ch,
    };
    text.chars()
        .map(clean)
        .filter(|ch| !ch.is_control())
        .collect()
}

/// At most `max` bytes, cut between two letters, with a sign that it goes on.
pub fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.into();
    }
    let mut end = max.saturating_sub('…'.len_utf8());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// A whole number of a chain, `0x` and lower case without zeros in front, in
/// decimal digits.
pub fn decimal(hex: &str) -> Option<String> {
    let digits = hex.strip_prefix("0x")?;
    let ok = |ch: u8| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch);
    if digits.is_empty()
        || digits.len() > 64
        || (digits.len() > 1 && digits.starts_with('0'))
        || !digits.bytes().all(ok)
    {
        return None;
    }
    // The lowest digit first, as in a sum on paper.
    let mut sum: Vec<u8> = vec![0];
    for digit in digits.chars() {
        let mut carry = digit.to_digit(16)?;
        for place in &mut sum {
            let value = u32::from(*place) * 16 + carry;
            *place = (value % 10) as u8;
            carry = value / 10;
        }
        while carry > 0 {
            sum.push((carry % 10) as u8);
            carry /= 10;
        }
    }
    Some(
        sum.iter()
            .rev()
            .map(|place| char::from(b'0' + place))
            .collect(),
    )
}

/// A whole number as somebody wrote it, in decimal digits or as `0x…`, the way a
/// chain writes it. None when it is no number or longer than a chain has them.
pub fn hex(number: &str) -> Option<String> {
    let digits = match number.strip_prefix("0x") {
        Some(digits) => digits.to_ascii_lowercase(),
        None => {
            let own = number == "0" || !number.starts_with('0');
            if !own || number.is_empty() || number.len() > 78 {
                return None;
            }
            // The lowest digit first, as in `decimal`.
            let mut sum: Vec<u32> = vec![0];
            for digit in number.chars() {
                let mut carry = digit.to_digit(10)?;
                for place in &mut sum {
                    let value = *place * 10 + carry;
                    *place = value % 16;
                    carry = value / 16;
                }
                while carry > 0 {
                    sum.push(carry % 16);
                    carry /= 16;
                }
            }
            let digit = |place: &u32| char::from_digit(*place, 16);
            sum.iter().rev().map(digit).collect::<Option<String>>()?
        }
    };
    let short = digits.trim_start_matches('0');
    let ok = !digits.is_empty() && short.len() <= 64;
    let ok = ok && digits.bytes().all(|ch| ch.is_ascii_hexdigit());
    ok.then(|| format!("0x{}", if short.is_empty() { "0" } else { short }))
}

/// Whole numbers in decimal digits, smallest first.
pub fn compare(left: &str, right: &str) -> std::cmp::Ordering {
    let bare = |text: &str| text.trim_start_matches('0').to_string();
    let (left, right) = (bare(left), bare(right));
    left.len().cmp(&right.len()).then_with(|| left.cmp(&right))
}

/// Missing prices stay last, whether the shelf is cheapest or dearest first.
pub fn price_sort(left: &str, right: &str, dearest: bool) -> std::cmp::Ordering {
    match (left.is_empty(), right.is_empty()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        (false, false) if dearest => compare(right, left),
        (false, false) => compare(left, right),
    }
}

fn script(number: usize, digits: &[char; 10]) -> String {
    let text = number.to_string();
    let glyph = |ch: char| digits[ch.to_digit(10).unwrap_or(0) as usize];
    text.chars().map(glyph).collect()
}

const RAISED: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
const LOWERED: [char; 10] = ['₀', '₁', '₂', '₃', '₄', '₅', '₆', '₇', '₈', '₉'];

/// A long number made short, only where the short form is exactly the same.
fn compact(digits: &str) -> String {
    let zeros = digits.len() - digits.trim_end_matches('0').len();
    if digits.len() > 9 && digits.starts_with('1') && zeros == digits.len() - 1 {
        return format!("10{}", script(zeros, &RAISED));
    }
    for (suffix, count) in [("T", 12), ("B", 9), ("M", 6), ("K", 3)] {
        if digits.len() > count && zeros >= count && digits.len() - count <= 4 {
            return format!("{}{suffix}", &digits[..digits.len() - count]);
        }
    }
    digits.into()
}

/// `digits` with the point `places` from the end, and no zeros after the last
/// digit that says something.
pub fn shifted(digits: &str, places: usize) -> String {
    if places == 0 {
        return digits.into();
    }
    let padded = format!("{digits:0>width$}", width = places + 1);
    let (whole, part) = padded.split_at(padded.len() - places);
    let part = part.trim_end_matches('0');
    match part.is_empty() {
        true => whole.into(),
        false => format!("{whole}.{part}"),
    }
}

/// Zeros after the point are counted from three on, as prices of coins are
/// written: 0.0₁₂1 has twelve of them.
fn readable(exact: &str) -> String {
    let Some(part) = exact.strip_prefix("0.") else {
        return exact.into();
    };
    let digits = part.trim_start_matches('0');
    let zeros = part.len() - digits.len();
    match zeros {
        0..=2 => exact.into(),
        zeros => format!("0.0{}{digits}", script(zeros, &LOWERED)),
    }
}

/// What a price is in: the address of the coin, its name and its places.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coin {
    pub address: String,
    pub symbol: String,
    pub places: usize,
}

const OWN_COIN: &str = "0x0000000000000000000000000000000000000000";

/// A price for a card, and the same price in full.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Price {
    pub short: String,
    pub full: String,
}

/// A coin that this Home does not know is shown in its smallest unit: a guess
/// at its places would make a wrong price look right.
pub fn price(digits: &str, coin: &str, coins: &[Coin]) -> Price {
    if digits.is_empty() {
        let unknown = || "Price unavailable".to_string();
        return Price {
            short: unknown(),
            full: unknown(),
        };
    }
    let address = coin.to_ascii_lowercase();
    let known = coins.iter().find(|coin| coin.address == address);
    let (symbol, places) = match known {
        Some(coin) => (coin.symbol.as_str(), coin.places),
        None if address == OWN_COIN => ("of the chain's own coin", 18),
        None => {
            return Price {
                short: format!("{} units", compact(digits)),
                full: format!("{digits} smallest units of {address}"),
            }
        }
    };
    let exact = shifted(digits, places);
    let shown = readable(&exact);
    let mark = match symbol.to_ascii_uppercase().as_str() {
        "USDC" | "USDT" | "USD" => "$",
        "ETH" | "WETH" => "Ξ",
        _ => "",
    };
    let short = match mark {
        "" => format!("{shown} {symbol}"),
        mark => format!("{mark}{shown}"),
    };
    Price {
        short: short.trim_end().into(),
        full: format!("{exact} {symbol}").trim_end().into(),
    }
}

const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

fn rounded(bytes: u64, unit: usize, parts: u128) -> u128 {
    let whole = 1000u128.pow(unit as u32);
    (u128::from(bytes) * parts + whole / 2) / whole
}

fn unit_of(bytes: u64) -> usize {
    let mut unit = 0;
    while unit < UNITS.len() - 1
        && match unit {
            0 => bytes >= 1000,
            unit => rounded(bytes, unit, 10) >= 10_000,
        }
    {
        unit += 1;
    }
    unit
}

fn parts_of(unit: usize) -> u128 {
    match unit {
        0 => 1,
        3 => 100,
        _ => 10,
    }
}

fn in_parts(count: u128, unit: usize) -> String {
    let parts = parts_of(unit);
    let name = UNITS[unit];
    match parts {
        1 => format!("{count} {name}"),
        10 => format!("{}.{} {name}", count / 10, count % 10),
        _ => format!("{}.{:02} {name}", count / 100, count % 100),
    }
}

pub fn bytes(bytes: u64) -> String {
    let unit = unit_of(bytes);
    in_parts(rounded(bytes, unit, parts_of(unit)), unit)
}

/// "1.20 of 4.21 GB": both in the unit of the whole. The two are only the same
/// when everything is there.
pub fn bytes_of(done: u64, of: u64) -> String {
    let unit = unit_of(of);
    let size = rounded(of, unit, parts_of(unit));
    let mut here = rounded(done.min(of), unit, parts_of(unit));
    if done != of && here == size {
        here = size.saturating_sub(1);
    }
    format!("{} of {}", in_parts(here, unit), in_parts(size, unit))
}

pub fn percent(done: u64, of: u64) -> u64 {
    match done >= of {
        true => 100,
        false => (u128::from(done) * 100 / u128::from(of)).min(99) as u64,
    }
}

/// An address of a chain in the short form that a person compares.
pub fn short_address(address: &str) -> String {
    match address.len() > 14 && address.is_ascii() {
        true => format!("{}...{}", &address[..8], &address[address.len() - 6..]),
        false => address.into(),
    }
}

/// "2 items", "1 item".
pub fn count(number: u64, one: &str, many: &str) -> String {
    format!("{number} {}", if number == 1 { one } else { many })
}

/// The kind of a file in the shortest word that is true for it.
pub fn format_badge(mime: &str) -> String {
    let mime = mime.to_ascii_lowercase();
    let (group, name) = mime.split_once('/').unwrap_or(("", &mime));
    let badge = match name {
        "*" if matches!(group, "video" | "image" | "audio") => group.to_uppercase(),
        "*" => "FILE".into(),
        "quicktime" => "MOV".into(),
        "x-matroska" => "MKV".into(),
        "mpeg" if group == "audio" => "MP3".into(),
        "svg+xml" => "SVG".into(),
        "epub+zip" => "EPUB".into(),
        "vnd.openxmlformats-officedocument.wordprocessingml.document" => "DOCX".into(),
        "plain" => "TXT".into(),
        "jpeg" => "JPG".into(),
        name => name.strip_prefix("x-").unwrap_or(name).to_uppercase(),
    };
    match badge.len() {
        1..=6 => badge,
        _ => "FILE".into(),
    }
}

pub fn title_case(text: &str) -> String {
    let words = text.split(['-', '_', ' ']).filter(|word| !word.is_empty());
    let capital = |word: &str| {
        let mut chars = word.chars();
        let first = chars.next().map(|ch| ch.to_uppercase().collect::<String>());
        first.unwrap_or_default() + chars.as_str()
    };
    words.map(capital).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_numbers_of_a_chain_are_read_to_the_last_digit() {
        assert_eq!(decimal("0x0").unwrap(), "0");
        assert_eq!(decimal("0xf4240").unwrap(), "1000000");
        let most = format!("0x{}", "f".repeat(64));
        assert_eq!(
            decimal(&most).unwrap(),
            "115792089237316195423570985008687907853269984665640564039457584007913129639935"
        );
        for wrong in [
            "",
            "0x",
            "0x00",
            "0x0a",
            "0xA",
            "12",
            "0xg",
            &format!("0x1{}", "0".repeat(64)),
        ] {
            assert_eq!(decimal(wrong), None, "{wrong}");
        }
        assert!(compare("9", "10").is_lt());
        assert!(compare("0010", "10").is_eq());
        assert!(compare("200", "199").is_gt());
    }

    #[test]
    fn a_price_is_exact_and_short_only_where_that_is_the_same() {
        let coins = [
            Coin {
                address: format!("0x{}", "a".repeat(40)),
                symbol: "USDC".into(),
                places: 6,
            },
            Coin {
                address: format!("0x{}", "b".repeat(40)),
                symbol: "ELA".into(),
                places: 18,
            },
        ];
        let say = |digits: &str, coin: &str| price(digits, coin, &coins).short;
        assert_eq!(say("1500000", &coins[0].address), "$1.5");
        assert_eq!(
            say(
                "100000",
                &coins[0].address.to_uppercase().replace("0X", "0x")
            ),
            "$0.1"
        );
        assert_eq!(say("100000", &coins[1].address), "0.0₁₂1 ELA");
        assert_eq!(
            price("100000", &coins[1].address, &coins).full,
            "0.0000000000001 ELA"
        );
        assert_eq!(
            say("2000000000000000000", OWN_COIN),
            "2 of the chain's own coin"
        );
        let strange = format!("0x{}", "c".repeat(40));
        assert_eq!(say("100000", &strange), "100K units");
        assert_eq!(say("123456", &strange), "123456 units");
        assert_eq!(say("100000000000000000", &strange), "10¹⁷ units");
        assert_eq!(
            price("7", &strange, &coins).full,
            format!("7 smallest units of {strange}")
        );
    }

    #[test]
    fn a_download_says_the_same_number_twice_only_when_it_is_whole() {
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(1000), "1.0 KB");
        assert_eq!(bytes(4_212_345_678), "4.21 GB");
        assert_eq!(bytes(999_949), "999.9 KB");
        assert_eq!(bytes(999_960), "1.0 MB");
        assert_eq!(bytes(1_000_000), "1.0 MB");
        assert_eq!(bytes_of(1_200_000_000, 4_212_345_678), "1.20 GB of 4.21 GB");
        assert_eq!(bytes_of(4_212_345_677, 4_212_345_678), "4.20 GB of 4.21 GB");
        assert_eq!(bytes_of(4_212_345_678, 4_212_345_678), "4.21 GB of 4.21 GB");
        assert_eq!(percent(4_212_345_677, 4_212_345_678), 99);
        assert_eq!(percent(5, 5), 100);
        assert_eq!(percent(0, 0), 100);
    }

    #[test]
    fn words_from_outside_cannot_turn_or_flood_a_line() {
        assert_eq!(outside("a\u{202e}b\nc\u{7}"), "a\u{fffd}b c");
        assert_eq!(cut("äöü", 6), "äöü");
        assert_eq!(cut("äöüä", 7), "äö…");
        assert_eq!(
            short_address(&format!("0x{}", "1".repeat(40))),
            "0x111111...111111"
        );
        assert_eq!(format_badge("video/*"), "VIDEO");
        assert_eq!(format_badge("application/pdf"), "PDF");
        assert_eq!(format_badge("audio/mpeg"), "MP3");
        assert_eq!(format_badge("application/octet-stream"), "FILE");
        assert_eq!(title_case("music-video"), "Music Video");
    }
}
