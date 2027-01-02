//! Paid-item access proof format and guest-runnable verifier (P2-8).
//!
//! A proof binds one paid item, holder DID, finalized chain block, launch
//! session, challenge nonce, expiry timestamp, and Ed25519 `did:key` rights
//! signer under a domain-separated, length-prefixed canonical encoding.
//! Verification uses no filesystem or wall-clock access so both host code and
//! WASM capsules can execute the exact same check.
//!
//! Callers pass `now` as Unix epoch seconds. Guest `clock::now_ms()` is
//! monotonic uptime and must never be compared with `expires_at`.

use std::cmp::Ordering;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};
use thiserror::Error;

/// Canonical signing domain prefix for v1 access proofs.
pub const ACCESS_PROOF_DOMAIN: &str = "elastos.access-proof/v1";

/// Maximum byte length of any variable-length string field in an access proof.
pub const MAX_ACCESS_PROOF_FIELD_BYTES: usize = 512;

/// Minimum accepted challenge nonce length in bytes.
pub const MIN_ACCESS_PROOF_NONCE_BYTES: usize = 16;

/// Maximum accepted challenge nonce length in bytes.
pub const MAX_ACCESS_PROOF_NONCE_BYTES: usize = 64;

const BASE58_ALPHABET: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
const MULTICODEC_ED25519_PUB: [u8; 2] = [0xed, 0x01];
const DID_KEY_PREFIX: &str = "did:key:z";
const DID_KEY_ED25519_PREFIX: &str = "did:key:z6Mk";
const DID_KEY_ED25519_LEN: usize = 56;
const DID_KEY_DECODED_BYTES: usize = 34;
const ED25519_SIGNATURE_BYTES: usize = 64;

/// Paid-item access proof attested by a rights signer for one launch session.
///
/// `expires_at` is a Unix epoch second. Guests must not feed monotonic uptime
/// into verification; bind freshness with `nonce` instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessProof {
    pub item_id: String,
    /// The holder as the app was told of them at its start. Home uses a value
    /// good for that one start, which does not say who the person is.
    pub holder_did: String,
    pub block: u64,
    pub session: String,
    pub expires_at: u64,
    pub signer_did: String,
    pub nonce: Vec<u8>,
}

/// Plain-language refusal reason from access-proof encoding or verification.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AccessProofError {
    #[error("access proof has an invalid field: {0}")]
    InvalidField(&'static str),

    #[error("access proof encoding has the wrong domain")]
    WrongDomain,

    #[error("access proof encoding ended early")]
    UnexpectedEnd,

    #[error("access proof encoding has trailing bytes")]
    TrailingBytes,

    #[error("access proof encoding contains invalid UTF-8 in {0}")]
    InvalidUtf8(&'static str),

    #[error("access proof signer DID is not a canonical Ed25519 did:key")]
    InvalidSignerDid,

    #[error("access proof signer is not in the trusted signer list")]
    UntrustedSigner,

    #[error("access proof item does not match the expected item")]
    WrongItem,

    #[error("access proof holder DID does not match the expected holder")]
    WrongHolder,

    #[error("access proof session does not match the expected launch session")]
    WrongSession,

    #[error("access proof nonce does not match the expected challenge nonce")]
    WrongNonce,

    #[error("access proof has expired")]
    Expired,

    #[error("access proof signature is invalid")]
    InvalidSignature,
}

impl AccessProof {
    /// Validate every field of this proof without checking caller expectations
    /// or a signature.
    pub fn validate(&self) -> Result<(), AccessProofError> {
        validate_text_field(&self.item_id, "item_id")?;
        validate_text_field(&self.holder_did, "holder_did")?;
        validate_text_field(&self.session, "session")?;
        if self.expires_at == 0 {
            return Err(AccessProofError::InvalidField("expires_at"));
        }
        validate_nonce(&self.nonce, "nonce")?;
        let _ = decode_did_key_point(&self.signer_did)?;
        Ok(())
    }

    /// Canonical, domain-separated, length-prefixed bytes covered by the
    /// rights signer's Ed25519 signature.
    pub fn canonical_bytes(&self) -> Result<Vec<u8>, AccessProofError> {
        self.validate()?;
        let mut out = Vec::new();
        out.extend_from_slice(ACCESS_PROOF_DOMAIN.as_bytes());
        out.push(0);
        write_str(&mut out, &self.item_id, "item_id")?;
        write_str(&mut out, &self.holder_did, "holder_did")?;
        out.extend_from_slice(&self.block.to_be_bytes());
        write_str(&mut out, &self.session, "session")?;
        out.extend_from_slice(&self.expires_at.to_be_bytes());
        write_str(&mut out, &self.signer_did, "signer_did")?;
        write_bytes(&mut out, &self.nonce, "nonce")?;
        Ok(out)
    }

    /// Decode an access proof from its canonical bytes, refusing wrong
    /// domains, truncation, trailing bytes, or non-canonical encodings.
    pub fn from_canonical_bytes(bytes: &[u8]) -> Result<Self, AccessProofError> {
        let domain = ACCESS_PROOF_DOMAIN.as_bytes();
        let rest = bytes
            .strip_prefix(domain)
            .and_then(|tail| tail.strip_prefix(&[0u8]))
            .ok_or(AccessProofError::WrongDomain)?;
        let mut cursor = 0;
        let item_id = read_str(rest, &mut cursor, "item_id")?;
        let holder_did = read_str(rest, &mut cursor, "holder_did")?;
        let block = read_u64(rest, &mut cursor)?;
        let session = read_str(rest, &mut cursor, "session")?;
        let expires_at = read_u64(rest, &mut cursor)?;
        let signer_did = read_str(rest, &mut cursor, "signer_did")?;
        let nonce = read_bytes(rest, &mut cursor, "nonce")?;
        if cursor != rest.len() {
            return Err(AccessProofError::TrailingBytes);
        }
        let proof = Self {
            item_id,
            holder_did,
            block,
            session,
            expires_at,
            signer_did,
            nonce,
        };
        if proof.canonical_bytes()?.as_slice() != bytes {
            return Err(AccessProofError::InvalidField("non-canonical encoding"));
        }
        Ok(proof)
    }
}

/// Caller expectations for [`verify`].
///
/// `now_unix_secs` is Unix epoch seconds, not monotonic guest uptime from
/// `clock::now_ms()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessProofChallenge<'a> {
    pub trusted_signer_dids: &'a [&'a str],
    pub expected_item_id: &'a str,
    pub expected_holder_did: &'a str,
    pub expected_session: &'a str,
    pub expected_nonce: &'a [u8],
    pub now_unix_secs: u64,
}

/// Verify an access proof and its Ed25519 signature against the challenge.
pub fn verify(
    proof: &AccessProof,
    signature: &[u8],
    challenge: &AccessProofChallenge<'_>,
) -> Result<(), AccessProofError> {
    validate_text_field(challenge.expected_item_id, "expected_item_id")?;
    validate_text_field(challenge.expected_holder_did, "expected_holder_did")?;
    validate_text_field(challenge.expected_session, "expected_session")?;
    validate_nonce(challenge.expected_nonce, "expected_nonce")?;
    validate_text_field(&proof.item_id, "item_id")?;
    validate_text_field(&proof.holder_did, "holder_did")?;
    validate_text_field(&proof.session, "session")?;
    if proof.expires_at == 0 {
        return Err(AccessProofError::InvalidField("expires_at"));
    }
    validate_nonce(&proof.nonce, "nonce")?;

    let (signer_pubkey, signer_point) = decode_did_key_point(&proof.signer_did)?;
    let trusted = challenge
        .trusted_signer_dids
        .iter()
        .any(|candidate| *candidate == proof.signer_did);
    if !trusted {
        return Err(AccessProofError::UntrustedSigner);
    }
    if proof.item_id != challenge.expected_item_id {
        return Err(AccessProofError::WrongItem);
    }
    if proof.holder_did != challenge.expected_holder_did {
        return Err(AccessProofError::WrongHolder);
    }
    if proof.session != challenge.expected_session {
        return Err(AccessProofError::WrongSession);
    }
    if proof.nonce.as_slice() != challenge.expected_nonce {
        return Err(AccessProofError::WrongNonce);
    }
    if challenge.now_unix_secs >= proof.expires_at {
        return Err(AccessProofError::Expired);
    }

    let message = proof.canonical_bytes()?;
    verify_ed25519_strict(&signer_pubkey, &signer_point, &message, signature)
}

/// Decode a canonical Ed25519 `did:key:z6Mk...` into its 32 public-key bytes.
pub fn decode_did_key_ed25519(did: &str) -> Result<[u8; 32], AccessProofError> {
    decode_did_key_point(did).map(|(key_bytes, _)| key_bytes)
}

/// Encode a canonical, torsion-free Ed25519 public key as `did:key:z6Mk...`.
pub fn encode_did_key_ed25519(public_key: &[u8; 32]) -> Result<String, AccessProofError> {
    let _ = validate_public_key_point(public_key)?;
    Ok(encode_did_key_raw(public_key))
}

fn validate_text_field(value: &str, field: &'static str) -> Result<(), AccessProofError> {
    let invalid = value.is_empty()
        || value.trim() != value
        || value.len() > MAX_ACCESS_PROOF_FIELD_BYTES
        || value.bytes().any(|byte| byte < 0x20 || byte == 0x7f);
    if invalid {
        return Err(AccessProofError::InvalidField(field));
    }
    Ok(())
}

fn validate_nonce(nonce: &[u8], field: &'static str) -> Result<(), AccessProofError> {
    let len_ok =
        (MIN_ACCESS_PROOF_NONCE_BYTES..=MAX_ACCESS_PROOF_NONCE_BYTES).contains(&nonce.len());
    if !len_ok || nonce.iter().all(|&byte| byte == 0) {
        return Err(AccessProofError::InvalidField(field));
    }
    Ok(())
}

fn write_str(out: &mut Vec<u8>, value: &str, field: &'static str) -> Result<(), AccessProofError> {
    let len = u16::try_from(value.len()).map_err(|_| AccessProofError::InvalidField(field))?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(value.as_bytes());
    Ok(())
}

fn write_bytes(
    out: &mut Vec<u8>,
    value: &[u8],
    field: &'static str,
) -> Result<(), AccessProofError> {
    let len = u16::try_from(value.len()).map_err(|_| AccessProofError::InvalidField(field))?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(value);
    Ok(())
}

fn take_slice<'a>(
    input: &'a [u8],
    cursor: &mut usize,
    len: usize,
) -> Result<&'a [u8], AccessProofError> {
    let end = cursor
        .checked_add(len)
        .ok_or(AccessProofError::UnexpectedEnd)?;
    let slice = input
        .get(*cursor..end)
        .ok_or(AccessProofError::UnexpectedEnd)?;
    *cursor = end;
    Ok(slice)
}

fn read_u64(input: &[u8], cursor: &mut usize) -> Result<u64, AccessProofError> {
    let bytes: [u8; 8] = take_slice(input, cursor, 8)?
        .try_into()
        .map_err(|_| AccessProofError::UnexpectedEnd)?;
    Ok(u64::from_be_bytes(bytes))
}

fn read_str(
    input: &[u8],
    cursor: &mut usize,
    field: &'static str,
) -> Result<String, AccessProofError> {
    let len_bytes: [u8; 2] = take_slice(input, cursor, 2)?
        .try_into()
        .map_err(|_| AccessProofError::UnexpectedEnd)?;
    let len = usize::from(u16::from_be_bytes(len_bytes));
    if len == 0 || len > MAX_ACCESS_PROOF_FIELD_BYTES {
        return Err(AccessProofError::InvalidField(field));
    }
    let raw = take_slice(input, cursor, len)?;
    let text = std::str::from_utf8(raw).map_err(|_| AccessProofError::InvalidUtf8(field))?;
    Ok(text.to_string())
}

fn read_bytes(
    input: &[u8],
    cursor: &mut usize,
    field: &'static str,
) -> Result<Vec<u8>, AccessProofError> {
    let len_bytes: [u8; 2] = take_slice(input, cursor, 2)?
        .try_into()
        .map_err(|_| AccessProofError::UnexpectedEnd)?;
    let len = usize::from(u16::from_be_bytes(len_bytes));
    if !(MIN_ACCESS_PROOF_NONCE_BYTES..=MAX_ACCESS_PROOF_NONCE_BYTES).contains(&len) {
        return Err(AccessProofError::InvalidField(field));
    }
    Ok(take_slice(input, cursor, len)?.to_vec())
}

fn encode_did_key_raw(public_key: &[u8; 32]) -> String {
    let mut prefixed = [0u8; DID_KEY_DECODED_BYTES];
    prefixed[0] = MULTICODEC_ED25519_PUB[0];
    prefixed[1] = MULTICODEC_ED25519_PUB[1];
    prefixed[2..].copy_from_slice(public_key);
    format!("{DID_KEY_PREFIX}{}", encode_base58(&prefixed))
}

fn decode_did_key_point(did: &str) -> Result<([u8; 32], EdwardsPoint), AccessProofError> {
    if did.len() != DID_KEY_ED25519_LEN || !did.starts_with(DID_KEY_ED25519_PREFIX) {
        return Err(AccessProofError::InvalidSignerDid);
    }
    let multibase = did
        .strip_prefix(DID_KEY_PREFIX)
        .ok_or(AccessProofError::InvalidSignerDid)?;
    let bytes = decode_base58_exact::<DID_KEY_DECODED_BYTES>(multibase)
        .ok_or(AccessProofError::InvalidSignerDid)?;
    if bytes[..2] != MULTICODEC_ED25519_PUB {
        return Err(AccessProofError::InvalidSignerDid);
    }
    if encode_base58(&bytes) != multibase {
        return Err(AccessProofError::InvalidSignerDid);
    }
    let mut key_bytes = [0u8; 32];
    key_bytes.copy_from_slice(&bytes[2..]);
    let point = validate_public_key_point(&key_bytes)?;
    Ok((key_bytes, point))
}

fn validate_public_key_point(public_key: &[u8; 32]) -> Result<EdwardsPoint, AccessProofError> {
    let point = EdwardsPoint::decompress(public_key).ok_or(AccessProofError::InvalidSignerDid)?;
    if point.is_small_order() || !point.is_torsion_free() {
        return Err(AccessProofError::InvalidSignerDid);
    }
    Ok(point)
}

fn encode_base58(input: &[u8]) -> String {
    let leading_zeros = input.iter().take_while(|&&byte| byte == 0).count();
    let mut digits = Vec::new();
    for &byte in input {
        let mut carry = u32::from(byte);
        for digit in &mut digits {
            carry += u32::from(*digit) << 8;
            *digit = (carry % 58) as u8;
            carry /= 58;
        }
        while carry > 0 {
            digits.push((carry % 58) as u8);
            carry /= 58;
        }
    }
    let mut out = String::with_capacity(leading_zeros + digits.len());
    for _ in 0..leading_zeros {
        out.push('1');
    }
    for &digit in digits.iter().rev() {
        out.push(BASE58_ALPHABET[usize::from(digit)] as char);
    }
    out
}

fn decode_base58_exact<const N: usize>(text: &str) -> Option<[u8; N]> {
    let mut out = [0u8; N];
    let leading_ones = text.bytes().take_while(|&byte| byte == b'1').count();
    if leading_ones > N {
        return None;
    }
    for byte in text.bytes() {
        let value = BASE58_ALPHABET.iter().position(|&c| c == byte)? as u32;
        let mut carry = value;
        for slot in out.iter_mut().rev() {
            carry += u32::from(*slot) * 58;
            *slot = (carry & 0xff) as u8;
            carry >>= 8;
        }
        if carry != 0 {
            return None;
        }
    }
    if out[..leading_ones].iter().any(|&byte| byte != 0) {
        return None;
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// Strict RFC 8032 Ed25519 verification over public inputs (no secrets).
// ---------------------------------------------------------------------------

const MASK51: u64 = (1u64 << 51) - 1;

const fn make_exp(low: u8, high: u8) -> [u8; 32] {
    let mut bytes = [0xffu8; 32];
    bytes[0] = low;
    bytes[31] = high;
    bytes
}

/// `p - 2 = 2^255 - 21` in little-endian bytes.
const P_MINUS_2_LE: [u8; 32] = make_exp(0xeb, 0x7f);
/// `(p - 5) / 8 = 2^252 - 3` in little-endian bytes.
const P_MINUS_5_DIV_8_LE: [u8; 32] = make_exp(0xfd, 0x0f);
/// `(p - 1) / 4 = 2^253 - 5` in little-endian bytes.
const P_MINUS_1_DIV_4_LE: [u8; 32] = make_exp(0xfb, 0x1f);

/// Group order `L = 2^252 + 27742317777372353535851937790883648493` in
/// little-endian 64-bit limbs.
const GROUP_ORDER_L_LIMBS: [u64; 4] = [
    0x5812_631a_5cf5_d3ed, // limb 0
    0x14de_f9de_a2f7_9cd6, // limb 1
    0x0000_0000_0000_0000, // limb 2
    0x1000_0000_0000_0000, // limb 3
];

struct CurveConstants {
    d: Fe,
    two_d: Fe,
    sqrt_m1: Fe,
    base: EdwardsPoint,
}

fn curve() -> &'static CurveConstants {
    static CONSTANTS: OnceLock<CurveConstants> = OnceLock::new();
    CONSTANTS.get_or_init(|| {
        let d = Fe::ZERO
            .sub(Fe::from_u64(121_665))
            .mul(Fe::from_u64(121_666).invert());
        let two_d = d.add(d);
        let sqrt_m1 = Fe::from_u64(2).pow_bytes(&P_MINUS_1_DIV_4_LE);
        let by = Fe::from_u64(4).mul(Fe::from_u64(5).invert());
        let base = decompress_with_constants(&by.to_bytes(), d, sqrt_m1)
            .expect("RFC 8032 Ed25519 base point must decompress");
        CurveConstants {
            d,
            two_d,
            sqrt_m1,
            base,
        }
    })
}

/// Element of `GF(2^255 - 19)` in five 51-bit limbs (every limb `< 2^51`).
#[derive(Clone, Copy)]
struct Fe([u64; 5]);

impl Fe {
    const ZERO: Self = Self([0, 0, 0, 0, 0]);
    const ONE: Self = Self([1, 0, 0, 0, 0]);

    const fn from_u64(value: u64) -> Self {
        Self([value & MASK51, value >> 51, 0, 0, 0])
    }

    fn carry(mut h: [u64; 5]) -> Self {
        for _ in 0..2 {
            let c0 = h[0] >> 51;
            h[0] &= MASK51;
            h[1] += c0;
            let c1 = h[1] >> 51;
            h[1] &= MASK51;
            h[2] += c1;
            let c2 = h[2] >> 51;
            h[2] &= MASK51;
            h[3] += c2;
            let c3 = h[3] >> 51;
            h[3] &= MASK51;
            h[4] += c3;
            let c4 = h[4] >> 51;
            h[4] &= MASK51;
            h[0] += c4 * 19;
        }
        Self(h)
    }

    fn add(self, rhs: Self) -> Self {
        Self::carry([
            self.0[0] + rhs.0[0],
            self.0[1] + rhs.0[1],
            self.0[2] + rhs.0[2],
            self.0[3] + rhs.0[3],
            self.0[4] + rhs.0[4],
        ])
    }

    fn sub(self, rhs: Self) -> Self {
        let two_p0 = 2 * ((1u64 << 51) - 19);
        let two_pi = 2 * MASK51;
        Self::carry([
            self.0[0] + two_p0 - rhs.0[0],
            self.0[1] + two_pi - rhs.0[1],
            self.0[2] + two_pi - rhs.0[2],
            self.0[3] + two_pi - rhs.0[3],
            self.0[4] + two_pi - rhs.0[4],
        ])
    }

    fn neg(self) -> Self {
        Self::ZERO.sub(self)
    }

    fn mul(self, rhs: Self) -> Self {
        let a = self.0.map(u128::from);
        let b = rhs.0.map(u128::from);
        let b1_19 = b[1] * 19;
        let b2_19 = b[2] * 19;
        let b3_19 = b[3] * 19;
        let b4_19 = b[4] * 19;

        let mut t = [
            a[0] * b[0] + a[1] * b4_19 + a[2] * b3_19 + a[3] * b2_19 + a[4] * b1_19,
            a[0] * b[1] + a[1] * b[0] + a[2] * b4_19 + a[3] * b3_19 + a[4] * b2_19,
            a[0] * b[2] + a[1] * b[1] + a[2] * b[0] + a[3] * b4_19 + a[4] * b3_19,
            a[0] * b[3] + a[1] * b[2] + a[2] * b[1] + a[3] * b[0] + a[4] * b4_19,
            a[0] * b[4] + a[1] * b[3] + a[2] * b[2] + a[3] * b[1] + a[4] * b[0],
        ];

        let mask = u128::from(MASK51);
        for _ in 0..3 {
            let c0 = t[0] >> 51;
            t[0] &= mask;
            t[1] += c0;
            let c1 = t[1] >> 51;
            t[1] &= mask;
            t[2] += c1;
            let c2 = t[2] >> 51;
            t[2] &= mask;
            t[3] += c2;
            let c3 = t[3] >> 51;
            t[3] &= mask;
            t[4] += c3;
            let c4 = t[4] >> 51;
            t[4] &= mask;
            t[0] += c4 * 19;
        }
        Self([
            t[0] as u64,
            t[1] as u64,
            t[2] as u64,
            t[3] as u64,
            t[4] as u64,
        ])
    }

    fn pow_bytes(self, exp_le: &[u8; 32]) -> Self {
        let mut acc = Self::ONE;
        for &byte in exp_le.iter().rev() {
            for bit in (0..8).rev() {
                acc = acc.mul(acc);
                if (byte >> bit) & 1 == 1 {
                    acc = acc.mul(self);
                }
            }
        }
        acc
    }

    fn invert(self) -> Self {
        self.pow_bytes(&P_MINUS_2_LE)
    }

    fn to_bytes(self) -> [u8; 32] {
        let h = self.0;
        let mut q = h;
        q[0] += 19;
        let c0 = q[0] >> 51;
        q[0] &= MASK51;
        q[1] += c0;
        let c1 = q[1] >> 51;
        q[1] &= MASK51;
        q[2] += c1;
        let c2 = q[2] >> 51;
        q[2] &= MASK51;
        q[3] += c2;
        let c3 = q[3] >> 51;
        q[3] &= MASK51;
        q[4] += c3;
        let c4 = q[4] >> 51;
        q[4] &= MASK51;

        let r = if c4 != 0 { q } else { h };
        let w0 = r[0] | (r[1] << 51);
        let w1 = (r[1] >> 13) | (r[2] << 38);
        let w2 = (r[2] >> 26) | (r[3] << 25);
        let w3 = (r[3] >> 39) | (r[4] << 12);
        let mut out = [0u8; 32];
        out[0..8].copy_from_slice(&w0.to_le_bytes());
        out[8..16].copy_from_slice(&w1.to_le_bytes());
        out[16..24].copy_from_slice(&w2.to_le_bytes());
        out[24..32].copy_from_slice(&w3.to_le_bytes());
        out
    }

    fn from_y_bytes(bytes: &[u8; 32]) -> Option<(Self, u8)> {
        let sign = bytes[31] >> 7;
        let mut y_bytes = *bytes;
        y_bytes[31] &= 0x7f;

        let w0 = u64::from_le_bytes(y_bytes[0..8].try_into().ok()?);
        let w1 = u64::from_le_bytes(y_bytes[8..16].try_into().ok()?);
        let w2 = u64::from_le_bytes(y_bytes[16..24].try_into().ok()?);
        let w3 = u64::from_le_bytes(y_bytes[24..32].try_into().ok()?);

        let r0 = w0 & MASK51;
        let r1 = ((w0 >> 51) | (w1 << 13)) & MASK51;
        let r2 = ((w1 >> 38) | (w2 << 26)) & MASK51;
        let r3 = ((w2 >> 25) | (w3 << 39)) & MASK51;
        let r4 = (w3 >> 12) & MASK51;

        let is_ge_p =
            r4 == MASK51 && r3 == MASK51 && r2 == MASK51 && r1 == MASK51 && r0 >= (1u64 << 51) - 19;
        if is_ge_p {
            return None;
        }
        Some((Self([r0, r1, r2, r3, r4]), sign))
    }

    fn eq_fe(self, other: Self) -> bool {
        self.to_bytes() == other.to_bytes()
    }

    fn is_zero(self) -> bool {
        self.to_bytes() == [0u8; 32]
    }

    fn is_negative(self) -> u8 {
        self.to_bytes()[0] & 1
    }
}

/// Extended twisted Edwards point `(X : Y : Z : T)` on Ed25519.
#[derive(Clone, Copy)]
struct EdwardsPoint {
    x: Fe,
    y: Fe,
    z: Fe,
    t: Fe,
}

impl EdwardsPoint {
    const IDENTITY: Self = Self {
        x: Fe::ZERO,
        y: Fe::ONE,
        z: Fe::ONE,
        t: Fe::ZERO,
    };

    fn decompress(bytes: &[u8; 32]) -> Option<Self> {
        let constants = curve();
        decompress_with_constants(bytes, constants.d, constants.sqrt_m1)
    }

    fn add(self, rhs: Self) -> Self {
        let a = self.y.sub(self.x).mul(rhs.y.sub(rhs.x));
        let b = self.y.add(self.x).mul(rhs.y.add(rhs.x));
        let c = self.t.mul(curve().two_d).mul(rhs.t);
        let d = self.z.add(self.z).mul(rhs.z);
        let e = b.sub(a);
        let f = d.sub(c);
        let g = d.add(c);
        let h = b.add(a);
        Self {
            x: e.mul(f),
            y: g.mul(h),
            z: f.mul(g),
            t: e.mul(h),
        }
    }

    fn mul_scalar(self, scalar_le: &[u8; 32]) -> Self {
        let mut acc = Self::IDENTITY;
        for &byte in scalar_le.iter().rev() {
            for bit in (0..8).rev() {
                acc = acc.add(acc);
                if (byte >> bit) & 1 == 1 {
                    acc = acc.add(self);
                }
            }
        }
        acc
    }

    fn eq_point(self, other: Self) -> bool {
        let x_eq = self.x.mul(other.z).eq_fe(other.x.mul(self.z));
        let y_eq = self.y.mul(other.z).eq_fe(other.y.mul(self.z));
        x_eq && y_eq
    }

    fn is_identity(self) -> bool {
        self.eq_point(Self::IDENTITY)
    }

    fn is_small_order(self) -> bool {
        let p2 = self.add(self);
        let p4 = p2.add(p2);
        let p8 = p4.add(p4);
        p8.is_identity()
    }

    fn is_torsion_free(self) -> bool {
        let order = u256_to_le_bytes(&GROUP_ORDER_L_LIMBS);
        self.mul_scalar(&order).is_identity()
    }

    #[cfg(test)]
    fn compress(self) -> [u8; 32] {
        let z_inv = self.z.invert();
        let x = self.x.mul(z_inv);
        let y = self.y.mul(z_inv);
        let mut bytes = y.to_bytes();
        bytes[31] |= x.is_negative() << 7;
        bytes
    }
}

fn decompress_with_constants(bytes: &[u8; 32], d: Fe, sqrt_m1: Fe) -> Option<EdwardsPoint> {
    let (y, sign) = Fe::from_y_bytes(bytes)?;
    let y2 = y.mul(y);
    let u = y2.sub(Fe::ONE);
    let v = d.mul(y2).add(Fe::ONE);

    let v2 = v.mul(v);
    let v3 = v2.mul(v);
    let v7 = v3.mul(v3).mul(v);
    let uv7 = u.mul(v7);
    let mut x = u.mul(v3).mul(uv7.pow_bytes(&P_MINUS_5_DIV_8_LE));

    let vx2 = v.mul(x.mul(x));
    if !vx2.eq_fe(u) {
        if vx2.eq_fe(u.neg()) {
            x = x.mul(sqrt_m1);
        } else {
            return None;
        }
    }

    if x.is_zero() && sign == 1 {
        return None;
    }
    if x.is_negative() != sign {
        x = x.neg();
    }

    let t = x.mul(y);
    Some(EdwardsPoint {
        x,
        y,
        z: Fe::ONE,
        t,
    })
}

fn ge_u256(a: &[u64; 4], b: &[u64; 4]) -> bool {
    a.iter().rev().cmp(b.iter().rev()) != Ordering::Less
}

fn sub_u256(a: &[u64; 4], b: &[u64; 4]) -> [u64; 4] {
    let mut out = [0u64; 4];
    let mut borrow = 0u64;
    for ((slot, &ai), &bi) in out.iter_mut().zip(a.iter()).zip(b.iter()) {
        let (d1, b1) = ai.overflowing_sub(bi);
        let (d2, b2) = d1.overflowing_sub(borrow);
        *slot = d2;
        borrow = u64::from(b1 || b2);
    }
    out
}

fn u256_to_le_bytes(limbs: &[u64; 4]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (idx, limb) in limbs.iter().enumerate() {
        out[idx * 8..(idx + 1) * 8].copy_from_slice(&limb.to_le_bytes());
    }
    out
}

fn is_canonical_scalar(scalar_le: &[u8; 32]) -> bool {
    let order_le = u256_to_le_bytes(&GROUP_ORDER_L_LIMBS);
    scalar_le.iter().rev().cmp(order_le.iter().rev()) == Ordering::Less
}

fn reduce_scalar_mod_l(bytes_le: &[u8]) -> [u8; 32] {
    let mut rem = [0u64; 4];
    for &byte in bytes_le.iter().rev() {
        for bit in (0..8).rev() {
            let incoming = u64::from((byte >> bit) & 1);
            let c0 = rem[0] >> 63;
            let c1 = rem[1] >> 63;
            let c2 = rem[2] >> 63;
            rem[0] = (rem[0] << 1) | incoming;
            rem[1] = (rem[1] << 1) | c0;
            rem[2] = (rem[2] << 1) | c1;
            rem[3] = (rem[3] << 1) | c2;
            if ge_u256(&rem, &GROUP_ORDER_L_LIMBS) {
                rem = sub_u256(&rem, &GROUP_ORDER_L_LIMBS);
            }
        }
    }
    u256_to_le_bytes(&rem)
}

fn verify_ed25519_strict(
    pubkey_bytes: &[u8; 32],
    pubkey_point: &EdwardsPoint,
    message: &[u8],
    signature: &[u8],
) -> Result<(), AccessProofError> {
    if signature.len() != ED25519_SIGNATURE_BYTES {
        return Err(AccessProofError::InvalidSignature);
    }
    let r_bytes: [u8; 32] = signature[0..32]
        .try_into()
        .map_err(|_| AccessProofError::InvalidSignature)?;
    let s_bytes: [u8; 32] = signature[32..64]
        .try_into()
        .map_err(|_| AccessProofError::InvalidSignature)?;

    if !is_canonical_scalar(&s_bytes) {
        return Err(AccessProofError::InvalidSignature);
    }

    let r_point = EdwardsPoint::decompress(&r_bytes).ok_or(AccessProofError::InvalidSignature)?;
    if r_point.is_small_order() {
        return Err(AccessProofError::InvalidSignature);
    }

    let mut hasher = Sha512::new();
    hasher.update(r_bytes);
    hasher.update(pubkey_bytes);
    hasher.update(message);
    let digest: [u8; 64] = hasher.finalize().into();
    let k = reduce_scalar_mod_l(&digest);

    let lhs = curve().base.mul_scalar(&s_bytes);
    let rhs = r_point.add(pubkey_point.mul_scalar(&k));
    if lhs.eq_point(rhs) {
        Ok(())
    } else {
        Err(AccessProofError::InvalidSignature)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AccessPolicy;

    fn test_nonce() -> Vec<u8> {
        vec![0x42u8; 32]
    }

    macro_rules! verify {
        (
            $proof:expr,
            $signature:expr,
            $trusted:expr,
            $item:expr,
            $holder:expr,
            $session:expr,
            $nonce:expr,
            $now:expr $(,)?
        ) => {
            $crate::access_proof::verify(
                $proof,
                $signature,
                &AccessProofChallenge {
                    trusted_signer_dids: $trusted,
                    expected_item_id: $item,
                    expected_holder_did: $holder,
                    expected_session: $session,
                    expected_nonce: $nonce,
                    now_unix_secs: $now,
                },
            )
        };
        (
            $proof:expr,
            $signature:expr,
            $trusted:expr,
            $item:expr,
            $holder:expr,
            $session:expr,
            $now:expr $(,)?
        ) => {
            verify!(
                $proof,
                $signature,
                $trusted,
                $item,
                $holder,
                $session,
                &test_nonce(),
                $now,
            )
        };
    }

    fn le_bytes_to_u256(bytes: &[u8; 32]) -> [u64; 4] {
        [
            u64::from_le_bytes(bytes[0..8].try_into().unwrap()),
            u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
            u64::from_le_bytes(bytes[24..32].try_into().unwrap()),
        ]
    }

    fn scalar_mul_add_mod_l(k_le: &[u8; 32], a_le: &[u8; 32], r_le: &[u8; 32]) -> [u8; 32] {
        let k = le_bytes_to_u256(k_le);
        let a = le_bytes_to_u256(a_le);
        let r = le_bytes_to_u256(r_le);
        let mut acc = [0u64; 8];
        acc[0..4].copy_from_slice(&r);
        for (i, &ki) in k.iter().enumerate() {
            let mut carry = 0u128;
            for (j, &aj) in a.iter().enumerate() {
                let prod = u128::from(ki) * u128::from(aj) + u128::from(acc[i + j]) + carry;
                acc[i + j] = prod as u64;
                carry = prod >> 64;
            }
            let mut idx = i + 4;
            while carry > 0 {
                let sum = u128::from(acc[idx]) + carry;
                acc[idx] = sum as u64;
                carry = sum >> 64;
                idx += 1;
            }
        }
        let mut bytes = [0u8; 64];
        for (i, limb) in acc.iter().enumerate() {
            bytes[i * 8..(i + 1) * 8].copy_from_slice(&limb.to_le_bytes());
        }
        reduce_scalar_mod_l(&bytes)
    }

    fn test_signer(seed: [u8; 32]) -> ([u8; 32], String) {
        let digest: [u8; 64] = Sha512::digest(seed).into();
        let mut scalar = [0u8; 32];
        scalar.copy_from_slice(&digest[0..32]);
        scalar[0] &= 248;
        scalar[31] &= 127;
        scalar[31] |= 64;
        let pubkey = curve().base.mul_scalar(&scalar).compress();
        let did = encode_did_key_ed25519(&pubkey).unwrap();
        (seed, did)
    }

    fn sign_proof(seed: &[u8; 32], proof: &AccessProof) -> [u8; 64] {
        let message = proof.canonical_bytes().unwrap();
        let digest: [u8; 64] = Sha512::digest(seed).into();
        let mut scalar = [0u8; 32];
        scalar.copy_from_slice(&digest[0..32]);
        scalar[0] &= 248;
        scalar[31] &= 127;
        scalar[31] |= 64;
        let prefix = &digest[32..64];
        let pubkey = curve().base.mul_scalar(&scalar).compress();

        let mut r_hasher = Sha512::new();
        r_hasher.update(prefix);
        r_hasher.update(&message);
        let r_digest: [u8; 64] = r_hasher.finalize().into();
        let r = reduce_scalar_mod_l(&r_digest);
        let r_bytes = curve().base.mul_scalar(&r).compress();

        let mut k_hasher = Sha512::new();
        k_hasher.update(r_bytes);
        k_hasher.update(pubkey);
        k_hasher.update(&message);
        let k_digest: [u8; 64] = k_hasher.finalize().into();
        let k = reduce_scalar_mod_l(&k_digest);

        let s = scalar_mul_add_mod_l(&k, &scalar, &r);
        let mut sig = [0u8; 64];
        sig[0..32].copy_from_slice(&r_bytes);
        sig[32..64].copy_from_slice(&s);
        sig
    }

    // Six parent fields, then a big-endian length-prefixed nonce.
    // The Unit 1 parent has write_str and no nonce field, so this builder
    // stays on those symbols and the failing-first test compiles there.
    fn hand_built_access_proof_bytes(signer_did: &str, nonce: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(ACCESS_PROOF_DOMAIN.as_bytes());
        bytes.push(0);
        write_str(&mut bytes, "ab", "item_id").unwrap();
        write_str(&mut bytes, "cd", "holder_did").unwrap();
        bytes.extend_from_slice(&77u64.to_be_bytes());
        write_str(&mut bytes, "sess", "session").unwrap();
        bytes.extend_from_slice(&2_000u64.to_be_bytes());
        write_str(&mut bytes, signer_did, "signer_did").unwrap();
        let len = u16::try_from(nonce.len()).unwrap();
        bytes.extend_from_slice(&len.to_be_bytes());
        bytes.extend_from_slice(nonce);
        bytes
    }

    #[test]
    fn access_proof_from_canonical_bytes_accepts_hand_built_trailing_nonce() {
        // PAID-1-U1 failing-first: parent compiles this and returns TrailingBytes.
        let (_, signer_did) = test_signer([0x55; 32]);
        let nonce = [0xABu8; 32];
        let bytes = hand_built_access_proof_bytes(&signer_did, &nonce);
        let mut expected_suffix = vec![0x00, 0x20];
        expected_suffix.extend_from_slice(&nonce);
        assert_eq!(
            &bytes[bytes.len() - expected_suffix.len()..],
            expected_suffix.as_slice()
        );
        let parsed = AccessProof::from_canonical_bytes(&bytes).map(|proof| {
            (
                proof.item_id,
                proof.holder_did,
                proof.block,
                proof.session,
                proof.expires_at,
                proof.signer_did,
            )
        });
        assert_eq!(
            parsed,
            Ok((
                "ab".to_string(),
                "cd".to_string(),
                77,
                "sess".to_string(),
                2_000,
                signer_did,
            ))
        );
        let mut extra = bytes;
        extra.push(0);
        assert_eq!(
            AccessProof::from_canonical_bytes(&extra),
            Err(AccessProofError::TrailingBytes)
        );
    }

    #[test]
    fn access_proof_canonical_bytes_accept_trailing_length_prefixed_nonce() {
        // Unit 1 expansion: nonce refusals, bounds, and the canonical item id.
        // The parent TrailingBytes case is the hand-built test above.
        let (seed, signer_did) = test_signer([0x55; 32]);
        let nonce = vec![0xABu8; 32];
        let proof = AccessProof {
            item_id: "ab".to_string(),
            holder_did: "cd".to_string(),
            block: 77,
            session: "sess".to_string(),
            expires_at: 2_000,
            signer_did: signer_did.clone(),
            nonce: nonce.clone(),
        };
        let encoded = proof.canonical_bytes().unwrap();
        let mut expected_suffix = vec![0x00, 0x20];
        expected_suffix.extend_from_slice(&nonce);
        assert_eq!(
            &encoded[encoded.len() - expected_suffix.len()..],
            expected_suffix.as_slice()
        );
        assert_eq!(encoded, hand_built_access_proof_bytes(&signer_did, &nonce));
        assert_eq!(
            AccessProof::from_canonical_bytes(&encoded),
            Ok(proof.clone())
        );
        let signature = sign_proof(&seed, &proof);
        let trusted = [signer_did.as_str()];
        assert_eq!(
            verify!(&proof, &signature, &trusted, "ab", "cd", "sess", &nonce, 1_999),
            Ok(())
        );
        assert_eq!(
            verify!(
                &proof,
                &signature,
                &trusted,
                "ab",
                "cd",
                "sess",
                &[0xACu8; 32],
                1_999
            ),
            Err(AccessProofError::WrongNonce)
        );
        for bad in [
            Vec::<u8>::new(),
            vec![0x01; 15],
            vec![0u8; 32],
            vec![0x01; 65],
        ] {
            assert_eq!(
                verify!(&proof, &signature, &trusted, "ab", "cd", "sess", &bad, 1_999),
                Err(AccessProofError::InvalidField("expected_nonce"))
            );
            let bad_proof = AccessProof {
                nonce: bad,
                ..proof.clone()
            };
            assert_eq!(
                verify!(&bad_proof, &signature, &trusted, "ab", "cd", "sess", &nonce, 1_999),
                Err(AccessProofError::InvalidField("nonce"))
            );
            assert_eq!(
                bad_proof.validate(),
                Err(AccessProofError::InvalidField("nonce"))
            );
        }
        let mut tampered = proof.clone();
        tampered.nonce[0] ^= 0x01;
        assert_eq!(
            verify!(
                &tampered,
                &signature,
                &trusted,
                "ab",
                "cd",
                "sess",
                &tampered.nonce,
                1_999
            ),
            Err(AccessProofError::InvalidSignature)
        );
        let zero_expiry = AccessProof {
            expires_at: 0,
            ..proof.clone()
        };
        assert_eq!(
            zero_expiry.validate(),
            Err(AccessProofError::InvalidField("expires_at"))
        );
        assert_eq!(
            verify!(
                &zero_expiry,
                &signature,
                &trusted,
                "ab",
                "cd",
                "sess",
                &nonce,
                1_999
            ),
            Err(AccessProofError::InvalidField("expires_at"))
        );
        for len in [16usize, 64] {
            let boundary = vec![0xABu8; len];
            let built = hand_built_access_proof_bytes(&signer_did, &boundary);
            let parsed = AccessProof::from_canonical_bytes(&built).unwrap();
            assert_eq!(parsed.nonce, boundary);
            let boundary_sig = sign_proof(&seed, &parsed);
            assert_eq!(
                verify!(
                    &parsed,
                    &boundary_sig,
                    &trusted,
                    "ab",
                    "cd",
                    "sess",
                    &boundary,
                    1_999
                ),
                Ok(())
            );
        }
        assert_eq!(
            AccessProof::from_canonical_bytes(&hand_built_access_proof_bytes(
                &signer_did,
                &[0u8; 32],
            )),
            Err(AccessProofError::InvalidField("nonce"))
        );
        let policy = AccessPolicy {
            chain: "esc".into(),
            contract: "0x1111111111111111111111111111111111111111".into(),
            item_id: "42".into(),
            witnesses: Vec::new(),
        };
        assert_eq!(
            policy.canonical_item_id(),
            "esc:0x1111111111111111111111111111111111111111:42"
        );
    }

    #[test]
    fn access_proof_signature_covers_signer_did_with_fixed_key() {
        let (seed, signer_did) = test_signer([0x11; 32]);
        let (_, other_signer_did) = test_signer([0x22; 32]);
        let mut proof = AccessProof {
            item_id: "item".into(),
            holder_did: "holder".into(),
            block: 77,
            session: "session".into(),
            expires_at: 2_000,
            signer_did,
            nonce: test_nonce(),
        };
        let (key, point) = decode_did_key_point(&proof.signer_did).unwrap();
        let signature = sign_proof(&seed, &proof);
        assert_eq!(
            verify_ed25519_strict(&key, &point, &proof.canonical_bytes().unwrap(), &signature),
            Ok(())
        );

        // Keep the original verification key to isolate the signed field.
        proof.signer_did = other_signer_did;
        assert_eq!(
            verify_ed25519_strict(&key, &point, &proof.canonical_bytes().unwrap(), &signature),
            Err(AccessProofError::InvalidSignature)
        );
    }

    #[test]
    fn access_proof_refuses_wrong_item_wrong_holder_did_expired_or_bad_signature() {
        let (signer_seed, signer_did) = test_signer([0x11; 32]);
        let (second_seed, second_signer_did) = test_signer([0x22; 32]);
        let (_, holder_did) = test_signer([0x33; 32]);
        let (_, other_holder_did) = test_signer([0x44; 32]);

        let item_id = "esc:0x1111111111111111111111111111111111111111:42";
        let session = "session-launch-0001";
        let expires_at = 1_700_000_600;
        let now = 1_700_000_000;

        let proof = AccessProof {
            item_id: item_id.to_string(),
            holder_did: holder_did.clone(),
            block: 9_876_543,
            session: session.to_string(),
            expires_at,
            signer_did: signer_did.clone(),
            nonce: test_nonce(),
        };
        let signature = sign_proof(&signer_seed, &proof);
        let trusted = [signer_did.as_str()];

        // Accepted proof (including one second before expiry).
        assert_eq!(
            verify!(
                &proof,
                &signature,
                &trusted,
                item_id,
                &holder_did,
                session,
                now,
            ),
            Ok(())
        );
        assert_eq!(
            verify!(
                &proof,
                &signature,
                &trusted,
                item_id,
                &holder_did,
                session,
                expires_at - 1,
            ),
            Ok(())
        );

        // Wrong item.
        assert_eq!(
            verify!(
                &proof,
                &signature,
                &trusted,
                "esc:0x1111111111111111111111111111111111111111:99",
                &holder_did,
                session,
                now,
            ),
            Err(AccessProofError::WrongItem)
        );

        // Wrong holder DID.
        assert_eq!(
            verify!(
                &proof,
                &signature,
                &trusted,
                item_id,
                &other_holder_did,
                session,
                now,
            ),
            Err(AccessProofError::WrongHolder)
        );

        // Wrong launch session.
        assert_eq!(
            verify!(
                &proof,
                &signature,
                &trusted,
                item_id,
                &holder_did,
                "session-launch-0002",
                now,
            ),
            Err(AccessProofError::WrongSession)
        );

        // Expired at exact boundary and after boundary.
        assert_eq!(
            verify!(
                &proof,
                &signature,
                &trusted,
                item_id,
                &holder_did,
                session,
                expires_at,
            ),
            Err(AccessProofError::Expired)
        );
        assert_eq!(
            verify!(
                &proof,
                &signature,
                &trusted,
                item_id,
                &holder_did,
                session,
                expires_at + 1,
            ),
            Err(AccessProofError::Expired)
        );

        // Signer not in trusted list (empty or different trusted signer).
        let no_trusted: &[&str] = &[];
        assert_eq!(
            verify!(
                &proof,
                &signature,
                no_trusted,
                item_id,
                &holder_did,
                session,
                now,
            ),
            Err(AccessProofError::UntrustedSigner)
        );
        assert_eq!(
            verify!(
                &proof,
                &signature,
                &[second_signer_did.as_str()],
                item_id,
                &holder_did,
                session,
                now,
            ),
            Err(AccessProofError::UntrustedSigner)
        );

        // Bad signature: flipped bit, wrong length, or signed by another key.
        let mut flipped = signature;
        flipped[0] ^= 0x01;
        assert_eq!(
            verify!(
                &proof,
                &flipped,
                &trusted,
                item_id,
                &holder_did,
                session,
                now,
            ),
            Err(AccessProofError::InvalidSignature)
        );
        assert_eq!(
            verify!(
                &proof,
                &signature[..63],
                &trusted,
                item_id,
                &holder_did,
                session,
                now,
            ),
            Err(AccessProofError::InvalidSignature)
        );
        let wrong_key_sig = sign_proof(&second_seed, &proof);
        assert_eq!(
            verify!(
                &proof,
                &wrong_key_sig,
                &trusted,
                item_id,
                &holder_did,
                session,
                now,
            ),
            Err(AccessProofError::InvalidSignature)
        );

        // Any tampered field is refused by signature verification even when
        // caller expectations match the tampered claim.
        let mut tampered_item = proof.clone();
        tampered_item.item_id = "esc:0x1111111111111111111111111111111111111111:43".to_string();
        assert_eq!(
            verify!(
                &tampered_item,
                &signature,
                &trusted,
                &tampered_item.item_id,
                &holder_did,
                session,
                now,
            ),
            Err(AccessProofError::InvalidSignature)
        );

        let mut tampered_holder = proof.clone();
        tampered_holder.holder_did = other_holder_did.clone();
        assert_eq!(
            verify!(
                &tampered_holder,
                &signature,
                &trusted,
                item_id,
                &other_holder_did,
                session,
                now,
            ),
            Err(AccessProofError::InvalidSignature)
        );

        let mut tampered_block = proof.clone();
        tampered_block.block += 1;
        assert_eq!(
            verify!(
                &tampered_block,
                &signature,
                &trusted,
                item_id,
                &holder_did,
                session,
                now,
            ),
            Err(AccessProofError::InvalidSignature)
        );

        let mut tampered_session = proof.clone();
        tampered_session.session = "session-launch-tampered".to_string();
        assert_eq!(
            verify!(
                &tampered_session,
                &signature,
                &trusted,
                item_id,
                &holder_did,
                &tampered_session.session,
                now,
            ),
            Err(AccessProofError::InvalidSignature)
        );

        let mut tampered_expiry = proof.clone();
        tampered_expiry.expires_at += 60;
        assert_eq!(
            verify!(
                &tampered_expiry,
                &signature,
                &trusted,
                item_id,
                &holder_did,
                session,
                now,
            ),
            Err(AccessProofError::InvalidSignature)
        );

        let mut tampered_signer = proof.clone();
        tampered_signer.signer_did = second_signer_did.clone();
        let both_trusted = [signer_did.as_str(), second_signer_did.as_str()];
        assert_eq!(
            verify!(
                &tampered_signer,
                &signature,
                &both_trusted,
                item_id,
                &holder_did,
                session,
                now,
            ),
            Err(AccessProofError::InvalidSignature)
        );
    }

    #[test]
    fn canonical_encoding_is_domain_separated_length_prefixed_and_round_trips() {
        let (_, signer_did) = test_signer([0x55; 32]);
        let proof = AccessProof {
            item_id: "ab".to_string(),
            holder_did: "cd".to_string(),
            block: 77,
            session: "sess".to_string(),
            expires_at: 2_000,
            signer_did: signer_did.clone(),
            nonce: test_nonce(),
        };
        let encoded = proof.canonical_bytes().unwrap();
        assert_eq!(
            AccessProof::from_canonical_bytes(&encoded),
            Ok(proof.clone())
        );

        // Length prefixing prevents cross-field concatenation collisions.
        let shifted = AccessProof {
            item_id: "a".to_string(),
            holder_did: "bcd".to_string(),
            nonce: test_nonce(),
            ..proof.clone()
        };
        assert_ne!(encoded, shifted.canonical_bytes().unwrap());

        let mut wrong_domain = encoded.clone();
        wrong_domain[0] ^= 1;
        assert_eq!(
            AccessProof::from_canonical_bytes(&wrong_domain),
            Err(AccessProofError::WrongDomain)
        );

        let mut truncated = encoded.clone();
        truncated.pop();
        assert_eq!(
            AccessProof::from_canonical_bytes(&truncated),
            Err(AccessProofError::UnexpectedEnd)
        );

        let mut trailing = encoded;
        trailing.push(0);
        assert_eq!(
            AccessProof::from_canonical_bytes(&trailing),
            Err(AccessProofError::TrailingBytes)
        );

        // Empty or whitespace-padded fields and expectations fail closed.
        let (seed, did) = test_signer([0x66; 32]);
        let valid = AccessProof {
            signer_did: did.clone(),
            nonce: test_nonce(),
            ..proof
        };
        let sig = sign_proof(&seed, &valid);
        assert_eq!(
            verify!(&valid, &sig, &[did.as_str()], "", "cd", "sess", 1_000),
            Err(AccessProofError::InvalidField("expected_item_id"))
        );
        assert_eq!(
            verify!(&valid, &sig, &[did.as_str()], "ab", "", "sess", 1_000),
            Err(AccessProofError::InvalidField("expected_holder_did"))
        );
        assert_eq!(
            verify!(&valid, &sig, &[did.as_str()], "ab", "cd", "", 1_000),
            Err(AccessProofError::InvalidField("expected_session"))
        );
        let padded = AccessProof {
            session: " sess".to_string(),
            nonce: test_nonce(),
            ..valid
        };
        assert_eq!(
            padded.canonical_bytes(),
            Err(AccessProofError::InvalidField("session"))
        );
    }

    #[test]
    fn did_key_and_ed25519_strict_checks_reject_non_canonical_and_malleable_inputs() {
        // Algebraic invariant for the RFC 8032 Ed25519 base point B:
        // y = 4/5 mod (2^255 - 19) = [0x58, 0x66, ..., 0x66], and L * B == O.
        let mut expected_base = [0x66u8; 32];
        expected_base[0] = 0x58;
        assert_eq!(curve().base.compress(), expected_base);
        assert!(curve().base.is_torsion_free());
        assert!(!curve().base.is_small_order());

        // Reject identity, order-2, and non-canonical y >= p public keys.
        let mut identity = [0u8; 32];
        identity[0] = 1;
        assert_eq!(
            encode_did_key_ed25519(&identity),
            Err(AccessProofError::InvalidSignerDid)
        );
        let mut order_two = [0xffu8; 32];
        order_two[0] = 0xec;
        order_two[31] = 0x7f;
        assert_eq!(
            encode_did_key_ed25519(&order_two),
            Err(AccessProofError::InvalidSignerDid)
        );
        let mut non_canonical_y = [0xffu8; 32];
        non_canonical_y[0] = 0xed;
        non_canonical_y[31] = 0x7f;
        assert_eq!(
            encode_did_key_ed25519(&non_canonical_y),
            Err(AccessProofError::InvalidSignerDid)
        );
        // Reject a mixed-order torsion point (B + order-2 point: not small-order,
        // but not torsion-free).
        let order_two_point = EdwardsPoint::decompress(&order_two).unwrap();
        let mixed_torsion = curve().base.add(order_two_point).compress();
        assert_eq!(
            encode_did_key_ed25519(&mixed_torsion),
            Err(AccessProofError::InvalidSignerDid)
        );

        // Reject malformed did:key strings.
        let (seed, valid_did) = test_signer([0x77; 32]);
        assert!(decode_did_key_ed25519(&valid_did).is_ok());
        for bad in [
            "did:example:signer".to_string(),
            format!("{valid_did}#key"),
            valid_did.replacen("z", "z1", 1),
            encode_did_key_raw(&identity),
        ] {
            assert_eq!(
                decode_did_key_ed25519(&bad),
                Err(AccessProofError::InvalidSignerDid),
                "{bad}"
            );
        }

        // Reject non-canonical S >= L and small-order R in signatures.
        let proof = AccessProof {
            item_id: "item-1".to_string(),
            holder_did: "did:elastos:holder".to_string(),
            block: 500,
            session: "session-1".to_string(),
            expires_at: 2_000,
            signer_did: valid_did.clone(),
            nonce: test_nonce(),
        };
        let sig = sign_proof(&seed, &proof);
        assert_eq!(
            verify!(
                &proof,
                &sig,
                &[valid_did.as_str()],
                "item-1",
                "did:elastos:holder",
                "session-1",
                1_000,
            ),
            Ok(())
        );

        // Add L to S (malleable signature): must be refused.
        let s_limbs = le_bytes_to_u256(sig[32..64].try_into().unwrap());
        let mut malleable_s = [0u64; 4];
        let mut carry = 0u64;
        for ((slot, &si), &li) in malleable_s
            .iter_mut()
            .zip(s_limbs.iter())
            .zip(GROUP_ORDER_L_LIMBS.iter())
        {
            let (a1, c1) = si.overflowing_add(li);
            let (a2, c2) = a1.overflowing_add(carry);
            *slot = a2;
            carry = u64::from(c1 || c2);
        }
        let mut malleable_sig = sig;
        malleable_sig[32..64].copy_from_slice(&u256_to_le_bytes(&malleable_s));
        assert_eq!(
            verify!(
                &proof,
                &malleable_sig,
                &[valid_did.as_str()],
                "item-1",
                "did:elastos:holder",
                "session-1",
                1_000,
            ),
            Err(AccessProofError::InvalidSignature)
        );

        // Small-order R (identity point) must be refused.
        let mut small_r_sig = sig;
        small_r_sig[0..32].copy_from_slice(&identity);
        assert_eq!(
            verify!(
                &proof,
                &small_r_sig,
                &[valid_did.as_str()],
                "item-1",
                "did:elastos:holder",
                "session-1",
                1_000,
            ),
            Err(AccessProofError::InvalidSignature)
        );
    }
}
