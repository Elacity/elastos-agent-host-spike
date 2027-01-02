//! The code that a person takes from their old Home to their new one.

use anyhow::{ensure, Context as _, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use rand::RngCore as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use zeroize::{Zeroize as _, Zeroizing};

const PREFIX: &str = "elastos-move-1-";
const ID_BYTES: usize = 16;
const SECRET_BYTES: usize = 32;
const CHECK_BYTES: usize = 4;
const MAX_HOME_BYTES: usize = 128;

/// The name of one move. It says nothing about the person.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ParcelId(String);

impl ParcelId {
    pub fn fresh() -> Self {
        let mut bytes = [0u8; ID_BYTES];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        Self(hex::encode(bytes))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ParcelId {
    type Error = anyhow::Error;

    fn try_from(text: String) -> Result<Self> {
        let small = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
        ensure!(
            text.len() == ID_BYTES * 2 && text.bytes().all(small),
            "this is not the name of a move"
        );
        Ok(Self(text))
    }
}

impl From<ParcelId> for String {
    fn from(id: ParcelId) -> Self {
        id.0
    }
}

/// What the keys of one move are made from. It is wiped when it is let go.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret([u8; SECRET_BYTES]);

impl Secret {
    pub fn fresh() -> Self {
        let mut bytes = [0u8; SECRET_BYTES];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        Self(bytes)
    }

    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        Ok(Self(
            bytes.try_into().context("a move has 32 secret bytes")?,
        ))
    }

    pub fn as_bytes(&self) -> &[u8; SECRET_BYTES] {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Which Home to ask, for which move, and the secret that opens it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveCode {
    pub home: String,
    pub parcel: ParcelId,
    pub secret: Secret,
}

impl MoveCode {
    /// One line of letters, digits, `-` and `_`, to copy or to show as a picture.
    pub fn to_text(&self) -> Result<Zeroizing<String>> {
        ensure!(
            !self.home.is_empty() && self.home.len() <= MAX_HOME_BYTES,
            "a Home has a name of 1 to {MAX_HOME_BYTES} bytes"
        );
        let mut bytes = Zeroizing::new(Vec::new());
        bytes.push(self.home.len() as u8);
        bytes.extend_from_slice(self.home.as_bytes());
        bytes.extend_from_slice(&hex::decode(self.parcel.as_str())?);
        bytes.extend_from_slice(self.secret.as_bytes());
        let check = Sha256::digest(bytes.as_slice());
        bytes.extend_from_slice(&check[..CHECK_BYTES]);
        let mut text = Zeroizing::new(PREFIX.to_string());
        URL_SAFE_NO_PAD.encode_string(bytes.as_slice(), &mut text);
        Ok(text)
    }

    /// Reads a code that somebody pasted. A line break or a space that a letter
    /// or a mail put into it does no harm; a letter that is missing is noticed.
    pub fn parse(text: &str) -> Result<Self> {
        const WRONG: &str = "This is not a complete move code. Copy it again from your old Home.";
        ensure!(text.len() <= 1024, WRONG);
        let text = Zeroizing::new(
            text.chars()
                .filter(|letter| !letter.is_whitespace())
                .collect::<String>(),
        );
        let bytes = text
            .strip_prefix(PREFIX)
            .and_then(|body| URL_SAFE_NO_PAD.decode(body).ok())
            .map(Zeroizing::new)
            .context(WRONG)?;
        let (rest, check) = bytes
            .len()
            .checked_sub(CHECK_BYTES)
            .map(|at| bytes.split_at(at))
            .context(WRONG)?;
        ensure!(Sha256::digest(rest)[..CHECK_BYTES] == *check, WRONG);
        let (length, rest) = rest.split_first().context(WRONG)?;
        let length = usize::from(*length);
        ensure!(
            (1..=MAX_HOME_BYTES).contains(&length)
                && rest.len() == length + ID_BYTES + SECRET_BYTES,
            WRONG
        );
        let (home, rest) = rest.split_at(length);
        let (id, secret) = rest.split_at(ID_BYTES);
        Ok(Self {
            home: std::str::from_utf8(home).context(WRONG)?.to_string(),
            parcel: ParcelId(hex::encode(id)),
            secret: Secret::from_slice(secret)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code() -> MoveCode {
        MoveCode {
            home: "did:key:z6MkoldHome".into(),
            parcel: ParcelId::fresh(),
            secret: Secret::fresh(),
        }
    }

    #[test]
    fn a_code_comes_back_whole_also_with_breaks_in_it() {
        let code = code();
        let text = code.to_text().unwrap();
        assert_eq!(MoveCode::parse(&text).unwrap(), code);
        let folded = format!(" {}\r\n  {}\n", &text[..40], &text[40..]);
        assert_eq!(MoveCode::parse(&folded).unwrap(), code);
    }

    #[test]
    fn a_code_with_one_wrong_or_missing_letter_is_refused() {
        let text = code().to_text().unwrap();
        for at in PREFIX.len()..text.len() {
            let mut wrong = text.to_string().into_bytes();
            wrong[at] = if wrong[at] == b'A' { b'B' } else { b'A' };
            let wrong = String::from_utf8(wrong).unwrap();
            // The last letter can hold bits that belong to no byte.
            if let Ok(read) = MoveCode::parse(&wrong) {
                panic!("letter {at} was changed and {read:?} was read");
            }
            let mut short = text.to_string();
            short.remove(at);
            assert!(MoveCode::parse(&short).is_err(), "letter {at} is missing");
        }
        for text in ["", PREFIX, "elastos-move-2-AAAA", &"A".repeat(5000)] {
            assert!(MoveCode::parse(text).is_err());
        }
    }

    #[test]
    fn a_secret_is_not_printed() {
        let code = code();
        let shown = format!("{code:?}");
        assert!(shown.contains("Secret") && !shown.contains(&hex::encode(code.secret.0)));
    }
}
