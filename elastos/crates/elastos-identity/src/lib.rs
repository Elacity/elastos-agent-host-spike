//! Identity management for ElastOS
//!
//! Two identity primitives:
//! - **Device DID** (`did:key:z6Mk...`) — the local Carrier/node identity.
//!   Derived from device key via `derive_did()`. Used for node signing and
//!   peer transport, not as the human account root.
//! - **WebAuthn/Passkey** — local user authentication. Credentials encrypted
//!   with device key via AES-256-GCM.

mod did_key_public;
pub use did_key_public::{decode_did_key_public, encode_did_key_public, DidKeyError, DidKeyPublic};

pub mod signer;
pub mod store;
pub mod webauthn;

pub use signer::{
    authority_did, authority_signer, envelope_digest, existing_runtime_did,
    existing_runtime_signer, hold_no_keys, key_holder, market_subject_key, may_open_keys,
    runtime_did, runtime_signer, set_key_holder, DidSigner, KeyHolder, KeyRef, Person, Sealing,
    Signable,
};
#[cfg(unix)]
pub use store::KeptDeviceKey;

#[cfg(unix)]
pub use store::install_object_helper_runtime_did;
pub use store::load_existing_device_key;
pub use store::{
    decode_did_key, derive_did, derive_did_seed, derive_storage_key, device_key_path,
    encode_did_key, encode_signing_key_did, load_authority_did, load_existing_did, load_nickname,
    load_nickname_with_device_key, load_nickname_with_storage_key, load_or_create_device_key,
    load_or_create_did, save_nickname, save_nickname_with_device_key,
    save_nickname_with_storage_key, validate_canonical_ed25519_verifying_key_bytes,
    validate_nickname, IdentityData, IdentityStore, StoredCredential,
};
pub use store::{object_helper_installed_runtime_did, object_helper_process};
/// Nickname files stay under the expanded storage key.
///
/// `#[cfg(unix)]` comes before `#[cfg(test)]` because
/// `save_nickname_with_device_key` writes only on Unix. The test name is the
/// function name, so `--exact` selects this test and no other.
#[cfg(unix)]
#[cfg(test)]
#[test]
fn nickname_roundtrip_uses_storage_key_not_raw_device_key() {
    let dir = tempfile::tempdir().unwrap();
    let device_key = [0x5a; 32];
    save_nickname_with_device_key(dir.path(), &device_key, "ada").unwrap();
    let encrypted = std::fs::read(store::nickname_path(dir.path())).unwrap();
    let storage_key = derive_storage_key(&device_key);
    assert_ne!(storage_key, device_key);
    assert_eq!(
        store::decrypt_data(&storage_key, &encrypted).unwrap(),
        b"ada"
    );
    assert!(
        store::decrypt_data(&device_key, &encrypted).is_err(),
        "the raw device key is not the nickname AES key"
    );
}

pub use webauthn::{
    AuthenticationOutcome, AuthenticationResponse, AuthenticatorAssertionResponse,
    AuthenticatorAttestationResponse, AuthenticatorSelection, CreationOptions,
    CredentialDescriptor, IdentityManager, IdentityStatus, PubKeyCredParam,
    PublicKeyCredentialCreationOptions, PublicKeyCredentialRequestOptions, RegistrationOutcome,
    RegistrationResponse, RelyingParty, RequestOptions, UserEntity,
};

#[cfg(test)]
mod module_record_did_parity {
    #[test]
    fn module_record_did_matches_elastos_identity() {
        let fixture = "did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw";
        let key = crate::decode_did_key(fixture).unwrap();
        let encoded = elastos_module_record::encode_ed25519_did_key(key.as_bytes()).unwrap();
        assert_eq!(encoded, fixture);
        assert_eq!(encoded, crate::encode_did_key(&key).unwrap());
        let decoded = elastos_module_record::decode_canonical_ed25519_did_key(fixture).unwrap();
        assert_eq!(decoded.to_bytes(), key.to_bytes());

        for seed in [1u8, 7, 43, 255] {
            let signing = ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
            let did = crate::encode_signing_key_did(&signing);
            let bytes = signing.verifying_key().to_bytes();
            assert_eq!(
                elastos_module_record::encode_ed25519_did_key(&bytes).unwrap(),
                did
            );
            assert_eq!(
                crate::encode_did_key(&signing.verifying_key()).unwrap(),
                did
            );
            let decoded = elastos_module_record::decode_canonical_ed25519_did_key(&did).unwrap();
            assert_eq!(decoded.to_bytes(), bytes);
            assert_eq!(crate::decode_did_key(&did).unwrap().to_bytes(), bytes);
        }

        let weak = [
            236, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
            255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 127,
        ];
        let torsion = (curve25519_dalek::constants::ED25519_BASEPOINT_POINT
            + curve25519_dalek::constants::EIGHT_TORSION[1])
            .compress()
            .to_bytes();
        for bytes in [weak, torsion] {
            assert!(crate::validate_canonical_ed25519_verifying_key_bytes(bytes).is_err());
            assert!(elastos_module_record::encode_ed25519_did_key(&bytes).is_err());
        }
    }
}
