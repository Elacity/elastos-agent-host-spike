//! Bounded multicodec dispatch. Authority validation remains in `store`.
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DidKeyPublic {
    Ed25519(ed25519_dalek::VerifyingKey),
}

/// Unknown codec numbers are retained in the error for future dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DidKeyError {
    InvalidEncoding,
    UnsupportedCodec(u64),
}

impl fmt::Display for DidKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidEncoding => f.write_str("invalid canonical did:key"),
            Self::UnsupportedCodec(codec) => write!(f, "unsupported did:key codec {codec}"),
        }
    }
}
impl std::error::Error for DidKeyError {}

pub fn decode_did_key_public(did: &str) -> Result<DidKeyPublic, DidKeyError> {
    let invalid = DidKeyError::InvalidEncoding;
    if did.len() > 4096 || !did.is_ascii() {
        return Err(invalid);
    }
    let text = did.strip_prefix("did:key:z").ok_or(invalid.clone())?;
    let bytes = bs58::decode(text).into_vec().map_err(|_| invalid.clone())?;
    if bs58::encode(&bytes).into_string() != text {
        return Err(invalid);
    }
    let mut codec = 0u64;
    for (index, byte) in bytes.iter().copied().take(10).enumerate() {
        if index == 9 && byte > 1 {
            return Err(invalid);
        }
        codec |= u64::from(byte & 0x7f) << (index * 7);
        if byte & 0x80 == 0 {
            if index > 0 && byte == 0 {
                return Err(invalid);
            }
            return match codec {
                0xed => crate::store::decode_did_key(did)
                    .map(DidKeyPublic::Ed25519)
                    .map_err(|_| invalid),
                _ => Err(DidKeyError::UnsupportedCodec(codec)),
            };
        }
    }
    Err(invalid)
}

pub fn encode_did_key_public(codec: u64, key: &[u8]) -> Result<String, DidKeyError> {
    if codec != 0xed {
        return Err(DidKeyError::UnsupportedCodec(codec));
    }
    let bytes = key.try_into().map_err(|_| DidKeyError::InvalidEncoding)?;
    let key = crate::store::validate_canonical_ed25519_verifying_key_bytes(bytes)
        .map_err(|_| DidKeyError::InvalidEncoding)?;
    crate::store::encode_did_key(&key).map_err(|_| DidKeyError::InvalidEncoding)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixtures_round_trip_without_changing_legacy_authority() {
        let fixture = "did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw";
        let DidKeyPublic::Ed25519(key) = decode_did_key_public(fixture).unwrap();
        assert_eq!(
            hex::encode(key.as_bytes()),
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
        assert_eq!(
            encode_did_key_public(0xed, key.as_bytes()).unwrap(),
            fixture
        );
        assert_eq!(crate::encode_did_key(&key).unwrap(), fixture);
        for seed in [1, 43, 255] {
            let key = ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
            let did = crate::encode_signing_key_did(&key);
            let DidKeyPublic::Ed25519(decoded) = decode_did_key_public(&did).unwrap();
            assert_eq!(decoded, crate::decode_did_key(&did).unwrap());
            assert_eq!(
                encode_did_key_public(0xed, decoded.as_bytes()).unwrap(),
                did
            );
        }
    }

    #[test]
    fn malformed_and_unknown_codecs_fail_closed() {
        let unknown = format!("did:key:z{}", bs58::encode([0xec, 1, 42]).into_string());
        assert_eq!(
            decode_did_key_public(&unknown),
            Err(DidKeyError::UnsupportedCodec(0xec))
        );
        assert!(encode_did_key_public(0xec, &[0; 32]).is_err());
        for bytes in [vec![0xed, 0x81, 0], vec![0xed, 1, 1], vec![0xff; 11]] {
            assert!(decode_did_key_public(&format!(
                "did:key:z{}",
                bs58::encode(bytes).into_string()
            ))
            .is_err());
        }
        let did = crate::encode_signing_key_did(&ed25519_dalek::SigningKey::from_bytes(&[43; 32]));
        for bad in [
            did.replacen("z", "z1", 1),
            format!("{did}#key"),
            "did:key:z0".into(),
            "z".repeat(4097),
        ] {
            assert!(decode_did_key_public(&bad).is_err());
        }
    }
}
