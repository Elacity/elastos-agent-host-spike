//! The number itself: 8 or 12 digits. The last one is a check digit.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Damm's table (H. Michael Damm, 2004). Every row and column holds each digit once, and
/// `table[table[c][x]][y]` differs from `table[table[c][y]][x]` for every `c` and `x != y`. So one
/// wrong digit and two swapped neighbours always change the result, whatever the start value is.
const TABLE: [[u8; 10]; 10] = [
    [0, 3, 1, 7, 5, 9, 8, 6, 4, 2],
    [7, 0, 9, 2, 1, 5, 4, 8, 6, 3],
    [4, 2, 0, 6, 8, 7, 1, 3, 5, 9],
    [1, 7, 5, 0, 9, 8, 3, 4, 2, 6],
    [6, 1, 2, 3, 0, 4, 5, 9, 7, 8],
    [3, 6, 7, 4, 2, 0, 9, 5, 8, 1],
    [5, 8, 6, 9, 7, 2, 0, 1, 3, 4],
    [8, 9, 4, 5, 3, 6, 2, 0, 1, 7],
    [9, 4, 3, 8, 6, 1, 7, 2, 0, 5],
    [2, 5, 8, 1, 4, 3, 6, 7, 9, 0],
];

/// An Elastos Number whose check digit is right. It says nothing about whether
/// somebody has the number.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ElastosNumber(String);

/// Why a text is no Elastos Number, in words for the person who typed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadNumber {
    Letters,
    Length,
    Spelling,
    Mistyped,
}

impl BadNumber {
    pub fn words(self) -> &'static str {
        match self {
            Self::Letters => "a number has digits only",
            Self::Length => "a number has 8 or 12 digits",
            Self::Spelling => "a number is written in groups of four, like 1234-5678",
            Self::Mistyped => "this number has a typing mistake",
        }
    }
}

impl fmt::Display for BadNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.words())
    }
}

impl std::error::Error for BadNumber {}

/// The start value for a number of this length. They are chosen so that the two
/// examples, 1234-5678 and 1234-5678-9012, are well-formed.
fn start(length: usize) -> Option<u8> {
    match length {
        8 => Some(7),
        12 => Some(9),
        _ => None,
    }
}

fn run(start: u8, digits: &[u8]) -> u8 {
    digits.iter().fold(start, |state, digit| {
        TABLE[usize::from(state)][usize::from(digit - b'0')]
    })
}

impl ElastosNumber {
    fn from_digits(digits: String) -> Result<Self, BadNumber> {
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(BadNumber::Letters);
        }
        let start = start(digits.len()).ok_or(BadNumber::Length)?;
        match run(start, digits.as_bytes()) {
            0 => Ok(Self(digits)),
            _ => Err(BadNumber::Mistyped),
        }
    }

    /// A number as a person types it: the hyphens may be missing, or be spaces.
    pub fn typed(text: &str) -> Result<Self, BadNumber> {
        Self::from_digits(
            text.trim()
                .chars()
                .filter(|c| !matches!(c, ' ' | '-'))
                .collect(),
        )
    }

    /// The one spelling in an address and in signed papers: `1234-5678`.
    pub fn exact(text: &str) -> Result<Self, BadNumber> {
        let number = Self::typed(text)?;
        match number.to_string() == text {
            true => Ok(number),
            false => Err(BadNumber::Spelling),
        }
    }

    /// The 7 or 11 digits that an issuer chose, with their check digit.
    pub fn with_check_digit(free: &str) -> Result<Self, BadNumber> {
        if !free.bytes().all(|b| b.is_ascii_digit()) {
            return Err(BadNumber::Letters);
        }
        let start = start(free.len() + 1).ok_or(BadNumber::Length)?;
        // `TABLE[x][x]` is 0, so the state itself is the digit that ends at 0.
        let check = run(start, free.as_bytes());
        Self::from_digits(format!("{free}{check}"))
    }

    /// The 8 or 12 digits without hyphens.
    pub fn digits(&self) -> &str {
        &self.0
    }

    /// Whether a person can take one number for the other: fewer than three
    /// digits differ, the groups stand in another order, or the longer number
    /// begins or ends with the shorter one. The check digit does not help here,
    /// because both are numbers.
    pub fn looks_like(&self, other: &Self) -> bool {
        let (one, two) = (self.digits(), other.digits());
        if one.len() != two.len() {
            let (long, short) = [(one, two), (two, one)][usize::from(one.len() < two.len())];
            return long.starts_with(short) || long.ends_with(short);
        }
        let groups = |digits: &str| {
            let mut groups: Vec<_> = digits.as_bytes().chunks(4).map(<[u8]>::to_vec).collect();
            groups.sort_unstable();
            groups
        };
        let differ = one.bytes().zip(two.bytes()).filter(|(a, b)| a != b);
        differ.count() < 3 || groups(one) == groups(two)
    }
}

impl fmt::Display for ElastosNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (at, digit) in self.0.char_indices() {
            if at > 0 && at % 4 == 0 {
                f.write_str("-")?;
            }
            write!(f, "{digit}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for ElastosNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self}")
    }
}

impl Serialize for ElastosNumber {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ElastosNumber {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::exact(&text).map_err(serde::de::Error::custom)
    }
}

/// `elastos://<service>:<number>`: a service and the person whom it should reach. It names no
/// connection and no device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberAddress {
    pub service: String,
    pub number: ElastosNumber,
}

impl NumberAddress {
    /// `None` when `text` is another kind of name, for example a person's long ID.
    pub fn read(text: &str) -> Option<Result<Self, BadNumber>> {
        let (service, number) = text.strip_prefix("elastos://")?.split_once(':')?;
        let named = !service.is_empty()
            && service.len() <= 32
            && service.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
        named.then(|| {
            Ok(Self {
                service: service.to_string(),
                number: ElastosNumber::exact(number)?,
            })
        })
    }
}

impl fmt::Display for NumberAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "elastos://{}:{}", self.service, self.number)
    }
}
