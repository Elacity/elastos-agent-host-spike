//! The codes that people type: for the setup, on an invitation, on their paper.
//! 25 letters and digits hold 125 bits, so nobody can try them all.

use crate::{need, say};
use anyhow::Result;
use rand::RngCore as _;
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;
use zeroize::Zeroizing;

/// Without I, O, 0 and 1, which look alike on paper.
const LETTERS: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const LENGTH: usize = 25;
const GROUP: usize = 5;

pub struct Code(Zeroizing<String>);

impl Code {
    pub fn random() -> Self {
        let mut bytes = Zeroizing::new([0u8; LENGTH]);
        rand::rngs::OsRng.fill_bytes(&mut *bytes);
        let letters = bytes.iter().map(|b| LETTERS[usize::from(b & 31)] as char);
        Self(Zeroizing::new(letters.collect()))
    }

    /// Reads what a person typed. Small letters, spaces and dashes are fine.
    pub fn read(typed: &str) -> Result<Self> {
        let mut code = Zeroizing::new(String::with_capacity(LENGTH));
        for letter in typed.chars().filter(|c| !matches!(c, ' ' | '-')) {
            let letter = letter.to_ascii_uppercase();
            let known = letter.is_ascii() && LETTERS.contains(&(letter as u8));
            need(
                known && code.len() < LENGTH,
                "This is not a code of this household. A code has 25 letters and digits.",
            )?;
            code.push(letter);
        }
        if code.len() < LENGTH {
            return say("The code is not complete. It has 25 letters and digits.");
        }
        Ok(Self(code))
    }

    /// In groups of five, as it is shown and written down.
    pub fn shown(&self) -> Zeroizing<String> {
        let mut text = Zeroizing::new(String::with_capacity(LENGTH + LENGTH / GROUP));
        for (at, letter) in self.0.chars().enumerate() {
            if at > 0 && at % GROUP == 0 {
                text.push('-');
            }
            text.push(letter);
        }
        text
    }

    /// The last five letters. A person types them to show that they wrote the
    /// code down.
    pub fn ends_with(&self, typed: &str) -> bool {
        let typed = typed.trim().to_ascii_uppercase();
        let end = &self.0[LENGTH - GROUP..];
        bool::from(end.as_bytes().ct_eq(typed.as_bytes()))
    }

    /// What is stored instead of a code. `purpose` keeps one kind of code from
    /// passing for another.
    pub fn digest(&self, purpose: &str) -> String {
        let mut hash = Sha256::new();
        hash.update(b"elastos.household.code/v1\0");
        hash.update(purpose.as_bytes());
        hash.update([0]);
        hash.update(self.0.as_bytes());
        hex::encode(hash.finalize())
    }

    pub fn is(&self, purpose: &str, digest: &str) -> bool {
        bool::from(self.digest(purpose).as_bytes().ct_eq(digest.as_bytes()))
    }

    pub(crate) fn secret(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_read_the_way_people_write_it() {
        let code = Code::random();
        let shown = code.shown();
        assert_eq!(shown.len(), 29);
        let digest = code.digest("invitation");
        for typed in [
            shown.to_string(),
            shown.to_lowercase(),
            shown.replace('-', " "),
            shown.replace('-', ""),
        ] {
            assert!(Code::read(&typed).unwrap().is("invitation", &digest));
        }
        assert!(code.ends_with(&format!(" {} ", shown[24..].to_lowercase())));
        assert!(!code.ends_with(&shown[..5]) || shown[..5] == shown[24..]);
        assert!(!code.ends_with(""));
    }

    #[test]
    fn a_code_of_one_kind_is_no_code_of_another_kind() {
        let code = Code::random();
        assert!(!code.is("setup", &code.digest("invitation")));
        assert!(!Code::random().is("setup", &code.digest("setup")));
    }

    #[test]
    fn an_incomplete_or_foreign_code_is_refused_in_words() {
        let short = Code::read("ABCDE-FGHJK").err().unwrap().to_string();
        assert!(short.contains("not complete"), "{short}");
        for foreign in ["ABCDE-FGH1K", "ÄBCDE", &"A".repeat(26)] {
            let text = Code::read(foreign).err().unwrap().to_string();
            assert!(text.contains("not a code of this household"), "{text}");
        }
    }
}
