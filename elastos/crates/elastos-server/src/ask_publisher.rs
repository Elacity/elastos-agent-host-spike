//! When a signed app is refused only because nobody approved its publisher,
//! the command asks Home through the publisher-trust request route. The
//! command never approves a publisher and never writes trust.

use std::path::Path;
use std::time::Duration;

use elastos_bundle_identity::LabCid;

use crate::bundle_admission::{
    bundle_signature_path, bundle_slot, verified_bundle_signer, BundleRefusal,
};
use crate::runtime::Runtime;
use crate::stage_cmd::{named_bundle, staged_walk, STAGING_BUNDLE_WALK_BUDGET};

/// Home is not running, so the command cannot ask.
const START_HOME: &str = "Start Home first.";

/// A locked Home takes no request.
const UNLOCK_HOME: &str =
    "Home is locked. Open Home and type your passphrase, then run this command again.";

const ASK_TIMEOUT: Duration = Duration::from_secs(5);

/// The sentence the command ends with after it has asked Home.
fn sentence(did: &str) -> String {
    format!(
        "Nobody on this Home has approved this app's publisher (key {did}). Open Home, compare the key and approve it, then try again."
    )
}

/// After staging refused, ask Home when the only missing piece is approval.
pub async fn after_stage_refusal(
    runtime: &Runtime,
    data_dir: &Path,
    folder: &Path,
    signature: &Path,
    refusal: &BundleRefusal,
) -> anyhow::Result<()> {
    if !approval_refusal(refusal) {
        return Ok(());
    }
    let missing = missing_approval(runtime, data_dir, folder, signature).await;
    let Some((did, app_name)) = missing else {
        return Ok(());
    };
    ask_home(data_dir, &did, &app_name).await?;
    anyhow::bail!("{}", sentence(&did));
}

/// The same after a start of `folder` refused. A start uses the stored app and
/// its stored signature, so Home is asked about those. An app that is not
/// stored has no signature there, and its refusal already says to store it.
pub async fn after_run_refusal(
    runtime: &Runtime,
    data_dir: &Path,
    folder: &Path,
    expected_cid: Option<&LabCid>,
    refusal: &BundleRefusal,
) -> anyhow::Result<()> {
    let store = crate::runtime::shared_home_bundle_and_trust_dir(data_dir);
    let Ok(cid) = named_bundle(folder, expected_cid) else {
        return Ok(());
    };
    let (slot, signature) = (
        bundle_slot(&store, &cid),
        bundle_signature_path(&store, &cid),
    );
    after_stage_refusal(runtime, &store, &slot, &signature, refusal).await
}

/// Refusals that can mean the publisher is not approved yet.
fn approval_refusal(refusal: &BundleRefusal) -> bool {
    matches!(
        refusal,
        BundleRefusal::SignatureNotAccepted
            | BundleRefusal::TrustSetEmpty
            | BundleRefusal::Walk {
                code: "bundle_not_release_row",
                ..
            }
    )
}

/// The signer and the app's name, when Home would store this refused app as
/// soon as its publisher is approved. Admission itself answers that, so any
/// other fault of the app keeps its own refusal and asks nothing.
async fn missing_approval(
    runtime: &Runtime,
    data_dir: &Path,
    folder: &Path,
    signature: &Path,
) -> Option<(String, String)> {
    let (bundle, report) = staged_walk(folder).ok()?;
    let did = verified_bundle_signer(signature, &bundle.cid()).ok()?;
    if bundle.manifest_role() == "provider" {
        return None;
    }
    let app_name = bundle.manifest_name().to_string();
    if app_name.is_empty() || app_name.len() > 128 || app_name.chars().any(char::is_control) {
        return None;
    }
    let budget = STAGING_BUNDLE_WALK_BUDGET;
    runtime
        .would_stage_once_approved(&did, signature, &bundle, &report, budget, data_dir)
        .await
        .then_some((did, app_name))
}

async fn ask_home(data_dir: &Path, did: &str, app_name: &str) -> anyhow::Result<()> {
    let Some(coords) = crate::runtime_control::running_home(data_dir).await else {
        anyhow::bail!("{START_HOME}");
    };
    let mut secret = [0u8; 32];
    getrandom::getrandom(&mut secret).map_err(|_| anyhow::anyhow!("random source unavailable"))?;
    let requester_secret = hex::encode(secret);
    // The publisher-trust route sits on Home's pages. The coords `api_url` is
    // the local control listener, which does not serve that route.
    let url = home_page_base(&coords)?.join("/api/home/publisher-trust/request")?;
    // Same 5 s bound as the other Home attach calls. The command asks once
    // and does not wait for the owner's decision.
    let client = crate::tls_provider::reqwest_client_builder()
        .timeout(ASK_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()?;
    let response = match client
        .post(url)
        .json(&serde_json::json!({
            "requester_secret": requester_secret,
            "did": did,
            "app_name": app_name,
        }))
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) if error.is_connect() => anyhow::bail!("{START_HOME}"),
        Err(error) => return Err(error.into()),
    };
    anyhow::ensure!(
        response.status() != reqwest::StatusCode::LOCKED,
        UNLOCK_HOME
    );
    anyhow::ensure!(
        response.status().is_success(),
        "Home could not take this publisher request."
    );
    Ok(())
}

fn home_page_base(
    coords: &crate::runtime_control::RuntimeCoords,
) -> anyhow::Result<crate::local_http::LoopbackHttpBaseUrl> {
    anyhow::ensure!(!coords.home_url.is_empty(), "{START_HOME}");
    let parsed = url::Url::parse(&coords.home_url)
        .map_err(|error| anyhow::anyhow!("Home URL is not valid: {error}"))?;
    anyhow::ensure!(
        parsed.query().is_none() && parsed.fragment().is_none(),
        "Home URL must not include a query or fragment"
    );
    crate::local_http::LoopbackHttpBaseUrl::parse(&parsed.origin().ascii_serialization())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime_control::RuntimeCoords;

    fn coords(home_url: &str) -> RuntimeCoords {
        RuntimeCoords {
            api_url: "http://127.0.0.1:9".into(),
            attach_secret: "secret".into(),
            pid: 1,
            runtime_kind: "gateway".into(),
            binary_sha256: String::new(),
            policy_sha256: String::new(),
            dependency_sha256: String::new(),
            generation: String::new(),
            process_start: String::new(),
            home_url: home_url.into(),
        }
    }

    #[test]
    fn home_page_base_takes_the_loopback_origin_and_refuses_the_rest() {
        let base = home_page_base(&coords("http://127.0.0.1:61180/home/")).unwrap();
        assert_eq!(base.as_str(), "http://127.0.0.1:61180/");
        let ipv6 = home_page_base(&coords("http://[::1]:61180/home/")).unwrap();
        assert_eq!(ipv6.as_str(), "http://[::1]:61180/");
        let localhost = home_page_base(&coords("http://localhost:61180/home/")).unwrap();
        assert_eq!(localhost.as_str(), "http://localhost:61180/");
        let mixed = home_page_base(&coords("http://LOCALHOST:61180/home/")).unwrap();
        assert_eq!(mixed.as_str(), "http://localhost:61180/");
        let https = home_page_base(&coords("https://127.0.0.1:61180/home/")).unwrap();
        assert_eq!(https.as_str(), "https://127.0.0.1:61180/");
        assert!(home_page_base(&coords("")).is_err());
        assert!(home_page_base(&coords("http://example.com/home/")).is_err());
        assert!(home_page_base(&coords("http://127.0.0.1:61180/home/?x=1")).is_err());
        assert!(home_page_base(&coords("http://127.0.0.1:61180/home/#card")).is_err());
        assert!(home_page_base(&coords("http://127.0.0.1:61180/home/../")).is_ok());
        assert!(home_page_base(&coords("ftp://127.0.0.1:61180/home/")).is_err());
        assert!(home_page_base(&coords("not a url")).is_err());
        assert!(home_page_base(&coords("http://[::1")).is_err());
    }
}
