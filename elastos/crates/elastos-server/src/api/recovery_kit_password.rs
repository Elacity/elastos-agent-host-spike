//! The password of a Recovery Kit: a kit that is locked with it, and opened again.

use aes_gcm::{aead::AeadInPlace, Aes256Gcm, KeyInit, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use elastos_wallet_contract::{recovery_json_bytes, WipingJson};
use rand::RngCore;
use serde_json::{json, Value};

use super::auth_gateway::{full_bundle_str, validate_full_recovery_bundle};
use super::recovery_note::{is_later, KitOfALaterVersion};

const FULL_RECOVERY_BUNDLE_PACKAGE_SCHEMA: &str = "elastos.full-recovery-bundle.package/v1";
const FULL_RECOVERY_BUNDLE_AAD_DOMAIN: &str = "elastos.full-recovery-bundle.package.v1";
const FULL_RECOVERY_BUNDLE_KDF_PARAMS: &str = "m=19456,t=2,p=1,len=32";

/// A kit is opened on another computer, whose keyboard may write "ạ" as one
/// character or as two. The password is kept with whole letters.
pub(super) fn whole_letters(password: &str) -> zeroize::Zeroizing<String> {
    zeroize::Zeroizing::new(crate::letter_forms::composed(password).into_owned())
}

pub(super) fn password_protected_full_recovery_bundle(
    bundle: &Value,
    password: &str,
) -> anyhow::Result<Value> {
    validate_full_recovery_bundle(bundle)?;
    let mut salt = [0u8; 32];
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut salt);
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let principal_id = full_bundle_str(bundle, "principal_id")?;
    let localhost_root = full_bundle_str(bundle, "localhost_root")?;
    let bundle_id = full_bundle_str(bundle, "bundle_id")?;
    let created_at = bundle
        .get("created_at")
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow::anyhow!("full recovery bundle missing created_at"))?;
    let key = derive_full_recovery_bundle_key(
        &whole_letters(password),
        &salt,
        principal_id,
        localhost_root,
        bundle_id,
    )?;
    let mut bytes = recovery_json_bytes(bundle)?;
    let cipher = Aes256Gcm::new_from_slice(&key[..])?;
    cipher
        .encrypt_in_place(
            Nonce::from_slice(&nonce),
            full_recovery_bundle_aad(principal_id, localhost_root, bundle_id).as_bytes(),
            &mut *bytes,
        )
        .map_err(|_| anyhow::anyhow!("full recovery bundle encryption failed"))?;
    let mut included = json!({
        "people_identity": bundle.pointer("/included/people_identity")
            .and_then(Value::as_bool).unwrap_or(false)
    });
    if let Some(left_out) = bundle.pointer("/included/left_out") {
        included["left_out"] = left_out.clone();
    }
    let mut package = json!({
        "schema": FULL_RECOVERY_BUNDLE_PACKAGE_SCHEMA,
        "principal_id": principal_id,
        "localhost_root": localhost_root,
        "bundle_id": bundle_id,
        "created_at": created_at,
        // Display-only coverage from the exact verified bundle we encrypted.
        // Recovery import continues to trust only the decrypted inner bundle.
        "included": included,
        "protection": {
            "cipher": "aes-256-gcm",
            "kdf": "argon2id",
            "kdf_params": FULL_RECOVERY_BUNDLE_KDF_PARAMS,
            "salt": URL_SAFE_NO_PAD.encode(salt),
            "nonce": URL_SAFE_NO_PAD.encode(nonce)
        }
    });
    package["protection"]["encrypted_full_recovery_bundle"] =
        Value::String(URL_SAFE_NO_PAD.encode(&*bytes));
    Ok(package)
}

fn is_other(package: &Value, field: &str, ours: &str) -> bool {
    let theirs = package.pointer(&format!("/protection/{field}"));
    theirs
        .and_then(Value::as_str)
        .is_some_and(|theirs| theirs != ours)
}

/// The lock of this kit is of a kind that is not known here.
pub(super) fn is_later_package(package: &Value) -> bool {
    is_later(package)
        || is_other(package, "cipher", "aes-256-gcm")
        || is_other(package, "kdf", "argon2id")
}

pub(super) fn full_recovery_bundle_from_password_package(
    package: &Value,
    password: &str,
) -> anyhow::Result<WipingJson> {
    anyhow::ensure!(!is_later_package(package), KitOfALaterVersion);
    if package.get("schema").and_then(Value::as_str) != Some(FULL_RECOVERY_BUNDLE_PACKAGE_SCHEMA) {
        anyhow::bail!("unsupported full recovery bundle package schema");
    }
    let principal_id = full_bundle_str(package, "principal_id")?;
    let localhost_root = full_bundle_str(package, "localhost_root")?;
    let bundle_id = full_bundle_str(package, "bundle_id")?;
    let protection = package
        .get("protection")
        .ok_or_else(|| anyhow::anyhow!("full recovery bundle package missing protection"))?;
    if protection.get("cipher").and_then(Value::as_str) != Some("aes-256-gcm") {
        anyhow::bail!("unsupported full recovery bundle package cipher");
    }
    if protection.get("kdf").and_then(Value::as_str) != Some("argon2id") {
        anyhow::bail!("unsupported full recovery bundle package kdf");
    }
    let salt = decode_package_field::<32>(protection, "salt")?;
    let nonce = decode_package_field::<12>(protection, "nonce")?;
    let mut bytes = zeroize::Zeroizing::new(
        URL_SAFE_NO_PAD
            .decode(full_bundle_str(
                protection,
                "encrypted_full_recovery_bundle",
            )?)
            .map_err(|_| anyhow::anyhow!("invalid encrypted full recovery bundle"))?,
    );
    let key =
        derive_full_recovery_bundle_key(password, &salt, principal_id, localhost_root, bundle_id)?;
    let cipher = Aes256Gcm::new_from_slice(&key[..])?;
    cipher
        .decrypt_in_place(
            Nonce::from_slice(&nonce),
            full_recovery_bundle_aad(principal_id, localhost_root, bundle_id).as_bytes(),
            &mut *bytes,
        )
        .map_err(|_| {
            // Another way from the password to the key: then the password can be right.
            if is_other(package, "kdf_params", FULL_RECOVERY_BUNDLE_KDF_PARAMS) {
                return KitOfALaterVersion.into();
            }
            anyhow::anyhow!("invalid full recovery bundle password or ciphertext")
        })?;
    let bundle: WipingJson = serde_json::from_slice(&bytes)?;
    if full_bundle_str(&bundle, "principal_id")? != principal_id
        || full_bundle_str(&bundle, "localhost_root")? != localhost_root
        || full_bundle_str(&bundle, "bundle_id")? != bundle_id
    {
        anyhow::bail!("full recovery bundle package binding mismatch");
    }
    Ok(bundle)
}

pub(super) fn derive_full_recovery_bundle_key(
    password: &str,
    salt: &[u8],
    principal_id: &str,
    localhost_root: &str,
    bundle_id: &str,
) -> anyhow::Result<zeroize::Zeroizing<[u8; 32]>> {
    let params = Params::new(19 * 1024, 2, 1, Some(32))
        .map_err(|err| anyhow::anyhow!("invalid full recovery bundle KDF params: {err}"))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = zeroize::Zeroizing::new([0u8; 32]);
    let mut input = zeroize::Zeroizing::new(String::with_capacity(
        principal_id.len() + localhost_root.len() + bundle_id.len() + password.len() + 3,
    ));
    use std::fmt::Write as _;
    write!(
        input,
        "{principal_id}:{localhost_root}:{bundle_id}:{password}"
    )?;
    argon2
        .hash_password_into(input.as_bytes(), salt, &mut key[..])
        .map_err(|err| anyhow::anyhow!("full recovery bundle key derivation failed: {err}"))?;
    Ok(key)
}

pub(super) fn full_recovery_bundle_aad(
    principal_id: &str,
    localhost_root: &str,
    bundle_id: &str,
) -> String {
    format!("{FULL_RECOVERY_BUNDLE_AAD_DOMAIN}\n{principal_id}\n{localhost_root}\n{bundle_id}")
}

pub(super) fn decode_package_field<const N: usize>(
    value: &Value,
    field: &str,
) -> anyhow::Result<[u8; N]> {
    let mut decoded = [0; N];
    let size = URL_SAFE_NO_PAD
        .decode_slice(full_bundle_str(value, field)?, &mut decoded)
        .map_err(|_| anyhow::anyhow!("full recovery bundle package invalid {field}"))?;
    anyhow::ensure!(
        size == N,
        "full recovery bundle package {field} must be {N} bytes"
    );
    Ok(decoded)
}
