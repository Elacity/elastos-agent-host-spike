//! Shared installed signed-release identity checks.
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Installed releases keep their signed channel when subscriptions change.
pub fn verify_installed_channel(subscribed: &str, signed: &str) -> Result<()> {
    let subscribed = subscribed.trim();
    let subscribed = if subscribed.is_empty() {
        "stable"
    } else {
        subscribed
    };
    ensure!(
        ["stable", "canary", "jetson-test"].contains(&signed) || signed == subscribed,
        "Installed release channel differs from the installed source"
    );
    Ok(())
}

/// Both installed readers bind the signed head to the exact release envelope.
pub fn verify_release_binding(head: &Value, bytes: &[u8], release: &Value) -> Result<()> {
    use sha2::Digest;
    let head = &head["payload"];
    let release = &release["payload"];
    if head["schema"].as_str() != Some("elastos.release.head/v1")
        || release["schema"].as_str() != Some("elastos.release/v1")
    {
        anyhow::bail!("Release head or release schema is unsupported");
    }
    let expected = head["release_sha256"]
        .as_str()
        .filter(|value| {
            value.len() == 64
                && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .ok_or_else(|| anyhow::anyhow!("Release head requires a lowercase SHA-256 envelope binding; ask the publisher to update its metadata"))?;
    let actual = hex::encode(sha2::Sha256::digest(bytes));
    if actual != expected {
        anyhow::bail!("Release envelope differs from the signed head; retry after the publisher finishes updating");
    }
    for field in ["version", "channel"] {
        let value = head[field]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Release head requires a nonempty {field}"))?;
        if release[field].as_str() != Some(value) {
            anyhow::bail!("Release head and release {field} must match");
        }
    }
    Ok(())
}

fn verify_envelope(bytes: &[u8], source: &Value, domain: &[u8]) -> Result<Value> {
    let pins = source["publisher_dids"]
        .as_array()
        .context("Installed publisher pins are missing")?;
    ensure!(
        !pins.is_empty()
            && pins
                .iter()
                .all(|pin| pin.as_str().is_some_and(|did| !did.is_empty())),
        "Installed publisher pins are missing"
    );
    let envelope: Value = serde_json::from_slice(bytes)?;
    let signer = envelope["signer_did"]
        .as_str()
        .context("Missing signer_did in envelope")?;
    ensure!(
        pins.iter().any(|pin| pin.as_str() == Some(signer)),
        "Signer DID mismatch: release signer differs from the installed publisher pins"
    );
    let key = elastos_identity::decode_did_key(signer)?;
    let signature = ed25519_dalek::Signature::from_slice(&hex::decode(
        envelope["signature"]
            .as_str()
            .context("Missing signature in envelope")?,
    )?)?;
    let payload = &envelope["payload"];
    ensure!(!payload.is_null(), "Missing payload in envelope");
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(serde_json::to_vec(payload)?);
    key.verify_strict(&hash.finalize(), &signature)
        .context("VM helper release signature refused")?;
    Ok(envelope)
}

pub fn admit_pair(
    source: &Value,
    head_bytes: &[u8],
    bytes: &[u8],
    repair_version: bool,
) -> Result<Value> {
    let head = verify_envelope(head_bytes, source, b"elastos.release.head.v1\0")?;
    let release = verify_envelope(bytes, source, b"elastos.release.v1\0")?;
    if let Some(cid) = source["head_cid"].as_str().filter(|cid| !cid.is_empty()) {
        elastos_namespace::verify_single_block_cid(cid, head_bytes).map_err(anyhow::Error::msg)?;
    }
    let cid = head["payload"]["latest_release_cid"]
        .as_str()
        .context("Installed release CID is missing")?;
    elastos_namespace::verify_single_block_cid(cid, bytes).map_err(anyhow::Error::msg)?;
    verify_release_binding(&head, bytes, &release)?;
    ensure!(
        (repair_version
            || release["payload"]["version"].as_str() == source["installed_version"].as_str())
            && source["installed_version"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
        "VM helper release version differs from the installed source"
    );
    verify_installed_channel(
        source["channel"].as_str().unwrap_or(""),
        release["payload"]["channel"].as_str().unwrap_or(""),
    )?;
    Ok(release)
}
