//! The names of services that other makers offer: `x-<maker>-<word>`.
//!
//! `<maker>` is the first 20 hex digits of the SHA-256 of the maker's key. Its
//! first 16 digits are the fingerprint a person compares when they approve that
//! maker. So nobody can offer a service under the name of another maker, and no
//! service of Home itself has a name that starts with `x-`.

/// Every such name starts with this, and no name of Home's own does.
pub const PREFIX: &str = "x-";
/// The hex digits of the maker's key in a name.
pub const MAKER_DIGITS: usize = 20;
/// A whole name is one service name, which has at most 63 characters.
pub const WORD_MAX: usize = 63 - PREFIX.len() - MAKER_DIGITS - 1;

/// A service name, taken apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutsideName<'a> {
    pub maker: &'a str,
    pub word: &'a str,
}

/// Whether `name` is in the part of the names that other makers have. It says
/// nothing about whether the name is a complete one: [`parse`] does.
pub fn claims_to_be(name: &str) -> bool {
    name.get(..PREFIX.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(PREFIX))
}

pub fn parse(name: &str) -> Option<OutsideName<'_>> {
    let rest = name.strip_prefix(PREFIX)?;
    let (maker, word) = rest.split_once('-')?;
    (is_maker(maker) && is_word(word)).then_some(OutsideName { maker, word })
}

/// The service a resource names, when another maker offers it.
pub fn of_resource(resource: &str) -> Option<&str> {
    crate::localhost::service_name(resource).filter(|name| parse(name).is_some())
}

/// The whole name of a maker's service.
pub fn name(maker: &str, word: &str) -> Option<String> {
    (is_maker(maker) && is_word(word)).then(|| format!("{PREFIX}{maker}-{word}"))
}

fn is_maker(maker: &str) -> bool {
    maker.len() == MAKER_DIGITS
        && maker
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The part of the name that the maker chooses.
pub fn is_word(word: &str) -> bool {
    word.len() <= WORD_MAX
        && word.starts_with(|first: char| first.is_ascii_lowercase())
        && !word.ends_with('-')
        && !word.contains("--")
        && word
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localhost;

    const MAKER: &str = "ab12cd34ef567890abcd";

    #[test]
    fn a_name_has_a_maker_and_a_word() {
        let whole = name(MAKER, "weather").unwrap();
        assert_eq!(whole, "x-ab12cd34ef567890abcd-weather");
        let parsed = parse(&whole).unwrap();
        assert_eq!((parsed.maker, parsed.word), (MAKER, "weather"));
        assert_eq!(
            parse(&name(MAKER, "my-notes2").unwrap()).unwrap().word,
            "my-notes2"
        );
        let longest = "w".repeat(WORD_MAX);
        assert_eq!(name(MAKER, &longest).unwrap().len(), 63);
        for word in [
            "",
            "-a",
            "a-",
            "a--b",
            "2a",
            "A",
            "a b",
            "a/b",
            "a.b",
            "ä",
            &"w".repeat(WORD_MAX + 1),
        ] {
            assert!(name(MAKER, word).is_none(), "{word:?}");
            assert!(parse(&format!("x-{MAKER}-{word}")).is_none(), "{word:?}");
        }
        for maker in [
            "",
            "ab12",
            &MAKER.to_uppercase(),
            &MAKER[1..],
            &format!("{MAKER}0"),
            "zz12cd34ef567890abcd",
        ] {
            assert!(name(maker, "weather").is_none(), "{maker:?}");
            assert!(parse(&format!("x-{maker}-weather")).is_none(), "{maker:?}");
        }
    }

    /// Both spellings of a resource lead to the one name, and Home takes it for
    /// a service of this computer.
    #[test]
    fn a_resource_of_such_a_service_is_a_local_service() {
        let whole = name(MAKER, "weather").unwrap();
        for scheme in ["localhost", "elastos"] {
            let resource = format!("{scheme}://{whole}/forecast");
            assert_eq!(of_resource(&resource), Some(whole.as_str()));
            assert_eq!(
                localhost::canonical_resource_name(&resource).unwrap(),
                format!("localhost://{whole}/forecast")
            );
        }
        for other in [
            "localhost://did/get_did",
            "elastos://chain/x",
            "localhost://Users/self",
            "x-1",
        ] {
            assert_eq!(of_resource(other), None, "{other}");
        }
    }

    #[test]
    fn no_name_of_home_is_one_of_these() {
        let home = localhost::LOCAL_SERVICE_NAMES
            .iter()
            .chain(localhost::ELASTOS_NETWORK_NAMES)
            .chain(localhost::ALL_ROOTS);
        for name in home {
            assert!(!claims_to_be(name), "{name}");
        }
        assert!(claims_to_be("x-anything") && claims_to_be("X-anything"));
    }
}
