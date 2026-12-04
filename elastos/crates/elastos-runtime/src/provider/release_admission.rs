//! Shared installed signed-release identity checks.
use anyhow::{ensure, Result};
use serde_json::Value;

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
        "VM helper release channel differs from the installed source"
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
