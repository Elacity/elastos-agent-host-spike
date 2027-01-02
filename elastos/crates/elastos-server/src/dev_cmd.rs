//! `elastos capsule sign` and `elastos capsule dev`: sign a built app, then
//! use it in a preview on this computer.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use elastos_server::dev_host::{DevHost, DevHostConfig};
use elastos_server::publisher_key;

/// How long the command waits for the app's first screen before it says so.
const FIRST_SCREEN: Duration = Duration::from_secs(5);

pub struct DevOptions {
    pub bundle: PathBuf,
    pub signature: Option<PathBuf>,
    pub port: u16,
    pub no_open: bool,
    pub json: bool,
}

pub fn run_sign(folder: PathBuf, out: Option<PathBuf>, json: bool) -> anyhow::Result<()> {
    require_built(&folder)?;
    let data_dir = publisher_key::publisher_key_data_dir()?;
    crate::security_cmd::ask_for_signing_keys_here();
    let signed = publisher_key::sign_bundle(&data_dir, &folder, out.as_deref())?;
    if signed.record_inside {
        eprintln!(
            "{}",
            elastos_server::words::again(publisher_key::RECORD_INSIDE_LINE)
        );
    }
    if json {
        println!("{}", publisher_key::sign_bundle_json(&signed)?);
        return Ok(());
    }
    tell!("cli.signed_your_app_with_your_own_key");
    tell!("cli.bundle_cid_cid", cid = signed.cid);
    tell!("cli.signer_did_signer_did", signer_did = signed.signer_did);
    tell!(
        "cli.fingerprint_fingerprint",
        fingerprint = signed.fingerprint
    );
    tell!(
        "cli.signature_file_signature_file",
        signature_file = signed.signature_file.display()
    );
    Ok(())
}

/// Show one signed app until Ctrl-C.
///
/// This process never opens the private key. It trusts the public half that
/// `capsule sign` saved, so an app cannot run beside the secret.
pub async fn run_dev(options: DevOptions) -> anyhow::Result<()> {
    let stop = elastos_server::api::server::host_stop_signal()?;
    require_built(&options.bundle)?;
    let signature_path = match options.signature {
        Some(path) => path,
        None => publisher_key::default_signature_path(&options.bundle)?,
    };
    let data_dir = publisher_key::publisher_key_data_dir()?;
    let host = DevHost::start(DevHostConfig {
        home: data_dir.clone(),
        bundle_dir: options.bundle,
        signature_path,
        trusted_verifying_key_hex: publisher_key::saved_public_key(&data_dir)?,
        port: options.port,
    })
    .await
    .map_err(with_next_step)?;
    let shown = show(&host, options.no_open, options.json, stop).await;
    let ended = host.shutdown().await;
    shown?;
    ended?;
    tell_error!("cli.preview_stopped");
    Ok(())
}

async fn show(
    host: &DevHost,
    no_open: bool,
    json: bool,
    stop: impl std::future::Future<Output = ()>,
) -> anyhow::Result<()> {
    tokio::pin!(stop);
    let ready = tokio::select! {
        ready = host.first_screen(FIRST_SCREEN) => ready?,
        () = &mut stop => return Ok(()),
    };
    let info = host.info();
    let text = |name: &str| info[name].as_str().unwrap_or_default().to_string();
    if json {
        let mut line = serde_json::json!({ "url": host.url });
        for name in [
            "bundle_cid",
            "signer_did",
            "app_name",
            "loader_sha256",
            "loader_verified",
        ] {
            line[name] = info[name].clone();
        }
        println!("{line}");
    } else {
        tell!(
            "cli.text_is_running_in_a_preview_on_this_computer",
            text = text("app_name")
        );
        println!();
        tell!("cli.open_url", url = host.url);
        tell!("cli.app_text", text = text("bundle_cid"));
        tell!("cli.signed_by_text", text = text("signer_did"));
        tell!(
            "cli.page_loader_text_verified",
            text = text("loader_sha256")
        );
        println!();
        tell!("cli.press_ctrl_c_to_stop");
    }
    std::io::stdout().flush()?;
    if !ready {
        tell_error!("cli.the_app_has_not_shown_a_screen_yet_the");
    }
    if !no_open {
        crate::open_browser(&host.url);
    }
    tokio::select! {
        () = &mut stop => return Ok(()),
        why = host.ended() => tell_error!("cli.why_the_page_shows_this_too_press_ctrl_c_to", why = why),
    }
    stop.await;
    Ok(())
}

fn require_built(folder: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        folder.is_dir(),
        say!("cli.there_is_no_built_app_at_folder_go_to_your"),
        folder = folder.display()
    );
    Ok(())
}

fn with_next_step(error: anyhow::Error) -> anyhow::Error {
    use elastos_server::bundle_admission::BundleRefusal;
    match error.downcast_ref::<BundleRefusal>() {
        None => return error,
        // The capsules of a Home release have these two. Building again changes nothing.
        Some(BundleRefusal::ManifestFieldRefused(field))
            if matches!(field.as_str(), "capabilities" | "permissions") =>
        {
            return anyhow::anyhow!(
                "{error}\n{}\n  \
                 \"asks\": [{{\"resource\": \"localhost://Users/self/.AppData/<name>/*\", \"actions\": [\"read\", \"write\"]}}]\n\
                 {}\n  elastos capsule build --replace\n  elastos capsule sign\n  elastos capsule dev",
                format_args!(say!("cli.a_signed_app_cannot_have_field_in_capsule"), field = field),
                say!("cli.more_is_in_docs_capsule_authoring_md_then_in"),
            );
        }
        Some(_) => {}
    }
    anyhow::anyhow!(
        say!("cli.error_the_preview_shows_only_an_app_that_you"),
        error = error
    )
}
