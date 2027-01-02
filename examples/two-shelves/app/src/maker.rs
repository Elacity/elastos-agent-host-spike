//! Who made the module, and whether these bytes are really theirs.
//!
//! The maker of the module signs a record of it: its name and the SHA-256 of its
//! bytes. They hand out the module, the record and their ID. This app is built
//! with the record and the ID, and Home delivers the module. The app checks that
//! the maker signed exactly these bytes, and only then asks Home to run them.
//! Home compares the bytes once more with what this app's own signature names.

use elastos_module_record::verify_module_record;
use serde::Deserialize;

/// The module's name, in its record and in this app.
pub const MODULE: &str = "common-threads";

#[derive(Clone, Debug, Deserialize)]
pub struct Maker {
    pub name: String,
    pub id: String,
    /// The record that the maker signed.
    #[serde(skip)]
    pub record: Vec<u8>,
}

/// A module whose maker is proven. Only [`Maker::check`] makes one, and only
/// one of these can be run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checked(Vec<u8>);

impl Checked {
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Maker {
    /// The maker's file, `{"name", "id"}`, and the record beside it.
    pub fn read(file: &str, record: &[u8]) -> Result<Self, String> {
        let maker: Self =
            serde_json::from_str(file).map_err(|_| "the maker's file cannot be read")?;
        Ok(Self {
            record: record.into(),
            ..maker
        })
    }

    pub fn check(&self, module: Vec<u8>) -> Result<Checked, String> {
        let refused = |why: &str| format!("{} did not sign this module: {why}", self.name);
        let record = verify_module_record(&self.record, &module, &[], &[&self.id]);
        let record = record.map_err(|error| refused(&error.to_string()))?;
        if record.name != MODULE {
            return Err(refused("the record is for another one"));
        }
        Ok(Checked(module))
    }

    /// The end of the maker's ID, to compare with what they publish.
    pub fn short(&self) -> String {
        crate::friend::short(&self.id)
    }
}

/// A maker for tests, with a key that everybody may know.
#[cfg(any(test, feature = "fake"))]
pub mod for_tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use elastos_module_record as record;

    pub fn maker(seed: u8, name: &str, module: &[u8]) -> Maker {
        let key = SigningKey::from_bytes(&[seed; 32]);
        let id = record::encode_ed25519_did_key(key.verifying_key().as_bytes()).unwrap();
        let payload = record::canonical_payload_for_module(name, &id, module, &[]).unwrap();
        let digest = record::domain_separated_digest(record::DOMAIN, &payload);
        let signature = key.sign(&digest).to_bytes();
        let signed =
            record::canonical_record_for_module(name, &id, module, &[], &signature).unwrap();
        Maker {
            name: "Night Ferry Tools".into(),
            id,
            record: signed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{for_tests::maker, *};

    #[test]
    fn only_the_bytes_that_the_maker_signed_can_be_run() {
        let ours = maker(1, MODULE, b"the module");
        assert_eq!(
            ours.check(b"the module".to_vec()).unwrap().bytes(),
            b"the module"
        );
        assert!(ours
            .check(b"the modulE".to_vec())
            .unwrap_err()
            .contains("Night Ferry Tools did not sign"));
        assert!(maker(1, "another", b"the module")
            .check(b"the module".to_vec())
            .is_err());
        // Somebody else signs the same module and says they are this maker.
        let other = Maker {
            id: ours.id.clone(),
            ..maker(2, MODULE, b"the module")
        };
        assert!(other
            .check(b"the module".to_vec())
            .unwrap_err()
            .contains("did not sign"));
        let mut torn = ours.clone();
        *torn.record.last_mut().unwrap() = b' ';
        assert!(torn.check(b"the module".to_vec()).is_err());
    }
}
