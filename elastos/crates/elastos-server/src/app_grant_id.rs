//! What an app holds of a grant.
//!
//! A grant names the person it was given to, so it would tell every app with
//! any right who that person is, and an app has to ask for that. An app
//! therefore gets the grant sealed. Only the Runtime that gave it can open it,
//! and only while it runs, as long as the grant itself lasts. To the app it is
//! an id. The same grant always has the same id, so the app can keep it, hand
//! it back, and recognise it when the grant is taken away.

use std::sync::OnceLock;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use elastos_runtime::capability::CapabilityToken;
use rand::RngCore;

const NONCE_BYTES: usize = 12;
/// Room for the person's identity as the grant holds it: its length in eight
/// bytes, then a `did:key`. A grant without one is filled up to the same size,
/// so the size of an id does not tell whether the person has an identity.
const IDENTITY_ROOM: usize = 8 + 56;

fn seal() -> &'static Aes256Gcm {
    static SEAL: OnceLock<Aes256Gcm> = OnceLock::new();
    SEAL.get_or_init(|| {
        let mut key = zeroize::Zeroizing::new([0u8; 32]);
        rand::rngs::OsRng.fill_bytes(key.as_mut_slice());
        Aes256Gcm::new_from_slice(key.as_slice()).expect("a key of 32 bytes")
    })
}

/// The id an app gets for `token`.
pub(crate) fn id_for_app(token: &CapabilityToken) -> Result<String, String> {
    let bytes = token.to_bytes()?;
    let held = token.principal_did().map_or(0, |did| 8 + did.len());
    let mut open = u32::try_from(bytes.len())
        .map_err(|_| "the grant is too large")?
        .to_be_bytes()
        .to_vec();
    open.extend_from_slice(&bytes);
    open.resize(open.len() + IDENTITY_ROOM.saturating_sub(held), 0);
    // The grant's own number is random and belongs to this one grant only.
    let nonce = &token.id().as_bytes()[..NONCE_BYTES];
    let sealed = seal()
        .encrypt(Nonce::from_slice(nonce), open.as_slice())
        .map_err(|_| "the grant cannot be sealed")?;
    Ok(BASE64.encode([nonce, sealed.as_slice()].concat()))
}

/// The grant behind an id from an app. A session of the HTTP interface holds
/// its grants as they are; those name nobody, so one that does is no id.
pub(crate) fn grant_behind(id: &str) -> Result<CapabilityToken, String> {
    let sealed = BASE64.decode(id).map_err(|error| error.to_string())?;
    if let Some((nonce, sealed)) = sealed.split_at_checked(NONCE_BYTES) {
        if let Ok(open) = seal().decrypt(Nonce::from_slice(nonce), sealed) {
            let (length, rest) = open.split_at_checked(4).ok_or("the grant is cut off")?;
            let length = u32::from_be_bytes(length.try_into().expect("four bytes")) as usize;
            return CapabilityToken::from_bytes(rest.get(..length).ok_or("the grant is cut off")?);
        }
    }
    CapabilityToken::from_base64(id).and_then(|token| match token.principal_did() {
        None => Ok(token),
        Some(_) => Err("this is not an id that an app was given".to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_common::SecureTimestamp;
    use elastos_runtime::capability::token::CapabilityTokenParts;
    use elastos_runtime::capability::{Action, ResourceId, TokenConstraints};

    const PERSON: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";

    fn grant(person: Option<&str>) -> CapabilityToken {
        let key = ed25519_dalek::SigningKey::from_bytes(&[9; 32]);
        let mut token = CapabilityToken::new_for_principal(CapabilityTokenParts {
            capsule: "app".into(),
            principal_did: person.map(str::to_string),
            issuer: key.verifying_key().to_bytes(),
            resource: ResourceId::new("localhost://Users/self/Documents/a.md"),
            action: Action::Read,
            constraints: TokenConstraints::default(),
            issued_at: SecureTimestamp::at(1),
            expiry: None,
        });
        token.sign(&key);
        token
    }

    #[test]
    fn an_apps_id_hides_the_person_and_opens_to_the_same_grant() {
        assert_eq!(PERSON.len() + 8, IDENTITY_ROOM);
        for person in [Some(PERSON), None] {
            let token = grant(person);
            let id = id_for_app(&token).unwrap();
            assert_eq!(id, id_for_app(&token).unwrap(), "one grant has one id");
            assert_eq!(
                grant_behind(&id).unwrap().to_bytes(),
                token.to_bytes(),
                "{person:?}"
            );
            let bytes = BASE64.decode(&id).unwrap();
            for part in ["did:key", &PERSON[8..], "localhost://", "app"] {
                assert!(
                    !bytes.windows(part.len()).any(|at| at == part.as_bytes()),
                    "{part} is readable"
                );
            }
        }
        // Not even the size tells whether there is somebody to ask about.
        let size = |person| id_for_app(&grant(person)).unwrap().len();
        assert_eq!(size(Some(PERSON)), size(None));
    }

    #[test]
    fn a_changed_id_and_a_bare_grant_that_names_somebody_are_refused() {
        let id = id_for_app(&grant(Some(PERSON))).unwrap();
        let mut bytes = BASE64.decode(&id).unwrap();
        for at in [0, NONCE_BYTES, bytes.len() - 1] {
            bytes[at] ^= 1;
            assert!(grant_behind(&BASE64.encode(&bytes)).is_err(), "byte {at}");
            bytes[at] ^= 1;
        }
        assert!(grant_behind(&grant(Some(PERSON)).to_base64().unwrap()).is_err());
        assert!(grant_behind(&grant(None).to_base64().unwrap()).is_ok());
        assert!(grant_behind("").is_err());
    }
}
