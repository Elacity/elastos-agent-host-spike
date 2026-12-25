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
    let signed = publisher_key::sign_bundle(&data_dir, &folder, out.as_deref())?;
    if signed.record_inside {
        eprintln!("{}", publisher_key::RECORD_INSIDE_LINE);
    }
    if json {
        println!("{}", publisher_key::sign_bundle_json(&signed)?);
        return Ok(());
    }
    println!("Signed your app with your own key.");
    println!("  bundle_cid:     {}", signed.cid);
    println!("  signer_did:     {}", signed.signer_did);
    println!("  fingerprint:    {}", signed.fingerprint);
    println!("  signature_file: {}", signed.signature_file.display());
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
    eprintln!("Preview stopped.");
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
        println!(
            "'{}' is running in a preview, on this computer only.",
            text("app_name")
        );
        println!();
        println!("  Open:        {}", host.url);
        println!("  App:         {}", text("bundle_cid"));
        println!("  Signed by:   {}", text("signer_did"));
        println!("  Page loader: {} (verified)", text("loader_sha256"));
        println!();
        println!("Press Ctrl-C to stop.");
    }
    std::io::stdout().flush()?;
    if !ready {
        eprintln!("The app has not shown a screen yet. The preview keeps waiting for it.");
    }
    if !no_open {
        crate::open_browser(&host.url);
    }
    tokio::select! {
        () = &mut stop => return Ok(()),
        why = host.ended() => eprintln!("{why}\nThe page shows this too. Press Ctrl-C to stop."),
    }
    stop.await;
    Ok(())
}

fn require_built(folder: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        folder.is_dir(),
        "There is no built app at '{}'. Go to your app's folder and run `elastos capsule build` first.",
        folder.display()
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
                "{error}\nA signed app cannot have `{field}`. In capsule.json, name what your app may \
                 ask for in `asks`, for example:\n  \
                 \"asks\": [{{\"resource\": \"localhost://Users/self/.AppData/<name>/*\", \"actions\": [\"read\", \"write\"]}}]\n\
                 docs/CAPSULE_AUTHORING.md says more. Then, in your app's folder, run:\n  \
                 elastos capsule build --replace\n  elastos capsule sign\n  elastos capsule dev"
            );
        }
        Some(_) => {}
    }
    anyhow::anyhow!(
        "{error}\nThe preview shows only an app that you built and signed. In your app's folder, run:\n  \
         elastos capsule build --replace\n  elastos capsule sign\n  elastos capsule dev"
    )
}
