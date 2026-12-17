use clap::Subcommand;
use std::sync::Arc;

use elastos_runtime::{capability, primitives};

#[derive(Subcommand)]
pub enum TlsCommand {
    /// Show CA certificate path and trust instructions
    Trust,
    /// Regenerate leaf certificate (e.g., after IP change)
    Regen,
}

#[derive(Subcommand)]
pub enum EmergencyCommand {
    /// Rotate signing key and invalidate all sessions/tokens
    Rotate {
        /// Reason for the emergency rotation
        #[arg(long, default_value = "key compromise")]
        reason: String,
    },
}

pub fn run_tls(tls_cmd: TlsCommand) -> anyhow::Result<()> {
    let data_dir = dirs::data_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp/elastos"))
        .join("elastos");
    match tls_cmd {
        TlsCommand::Trust => {
            elastos_tls::print_trust_instructions(&data_dir);
        }
        TlsCommand::Regen => {
            elastos_tls::regenerate_leaf(&data_dir)?;
        }
    }

    Ok(())
}

#[derive(Subcommand)]
pub enum SecurityCommand {
    /// Show the running Home's key status
    Status,
    /// Unlock Home with a passphrase
    Unlock,
    /// Lock Home
    Lock,
    /// Wrap the recovery key and retain the object provider's copy
    WrapKeys,
}

#[cfg(not(unix))]
pub async fn run_security(_: SecurityCommand) -> anyhow::Result<()> {
    anyhow::bail!("Home key custody is unavailable on this platform")
}

#[cfg(unix)]
pub async fn run_security(cmd: SecurityCommand) -> anyhow::Result<()> {
    use elastos_server::{
        api::{gateway, home_lock_gateway::HomeLockStatus},
        local_http::LoopbackHttpBaseUrl,
        runtime_control::{read_attachable_runtime_coords, AttachableRuntimeKind},
    };
    let dir = elastos_server::sources::default_data_dir();
    let coords = read_attachable_runtime_coords(&dir, AttachableRuntimeKind::Gateway)
        .await
        .ok_or_else(|| anyhow::anyhow!("Start Home first. This command needs a running Home."))?;
    let base =
        LoopbackHttpBaseUrl::parse(coords.home_url.strip_suffix("/home/").unwrap_or_default())?;
    let client = elastos_server::tls_provider::reqwest_client_builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let action = match cmd {
        SecurityCommand::Status => "lock-status",
        SecurityCommand::Lock => "lock",
        SecurityCommand::Unlock => "unlock",
        SecurityCommand::WrapKeys => "wrap-keys",
    };
    let url = base.join(&format!("/api/auth/home/{action}"))?;
    let request = if matches!(cmd, SecurityCommand::Status) {
        client
            .get(url.clone())
            .header("origin", url.origin().ascii_serialization())
    } else {
        // Use the same fresh passkey approval as home --cli-launch-token.
        let token = gateway::request_security_grant(base.as_str()).await?;
        let request = client.post(url).header("x-elastos-home-token", token);
        if matches!(cmd, SecurityCommand::Lock) {
            request
        } else {
            #[derive(serde::Serialize)]
            struct Input<'a> {
                passphrase: &'a str,
            }
            let phrase = read_passphrase().await?;
            request.json(&Input {
                passphrase: &phrase,
            })
        }
    };
    let response = request.send().await?;
    if !response.status().is_success() {
        return Err(security_refusal(action, response).await);
    }
    let status: HomeLockStatus = response.json().await?;
    println!("{}", serde_json::to_string(&status)?);
    Ok(())
}

#[cfg(unix)]
async fn security_refusal(action: &str, mut response: reqwest::Response) -> anyhow::Error {
    let status = response.status();
    let mut bytes = Vec::new();
    let reason = loop {
        match response.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= 1024 - bytes.len() => bytes.extend_from_slice(&chunk),
            Ok(None) => {
                break std::str::from_utf8(&bytes)
                    .ok()
                    .map(str::trim)
                    .filter(|text| {
                        elastos_server::api::home_lock_gateway::is_displayable_home_lock_error(text)
                    })
            }
            _ => break None,
        }
    };
    let reason = reason.unwrap_or("Check security status and the approval in Home.");
    anyhow::anyhow!("Home declined {action} ({status}). {reason}")
}

#[cfg(all(unix, test))]
#[tokio::test]
async fn security_refusal_preserves_bounded_gateway_guidance() {
    for (status, text) in [
        (
            422,
            "Run elastos security wrap-keys to wrap this Home's recovery key.",
        ),
        (
            429,
            "Too many Home unlock attempts. Try again in 60 seconds.",
        ),
        (
            503,
            "Home passphrase unlock requires the passphrase-unlock feature (argon2/zeroize)",
        ),
    ] {
        let response = axum::http::Response::builder()
            .status(status)
            .body(text)
            .unwrap();
        let message = security_refusal("unlock", response.into())
            .await
            .to_string();
        assert!(message.contains(text), "{message}");
    }
    for body in [
        vec![b'x'; 1025],
        vec![0xff, b'x'],
        br#"{"passphrase":"private"}"#.to_vec(),
        b"\x1b[2Jprivate".to_vec(),
    ] {
        let response = axum::http::Response::builder()
            .status(503)
            .body(body)
            .unwrap();
        let message = security_refusal("unlock", response.into())
            .await
            .to_string();
        assert!(message.ends_with("Check security status and the approval in Home."));
    }
}

#[cfg(unix)]
async fn read_passphrase() -> anyhow::Result<zeroize::Zeroizing<String>> {
    use std::io::{BufRead, IsTerminal, Read, Write};
    struct Echo(libc::termios);
    impl Drop for Echo {
        fn drop(&mut self) {
            // SAFETY: restore the settings read from the same open terminal.
            unsafe {
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0);
            }
            eprintln!();
        }
    }
    let stdin = std::io::stdin();
    let _echo = if stdin.is_terminal() {
        use tokio::signal::unix::{signal, SignalKind};
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        let terminal = tokio::io::unix::AsyncFd::new(std::io::stdin())?;
        // SAFETY: tcgetattr initializes the structure on success.
        let mut saved = std::mem::MaybeUninit::uninit();
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, saved.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let saved = unsafe { saved.assume_init() };
        let mut hidden = saved;
        hidden.c_lflag &= !(libc::ECHO | libc::ECHONL);
        if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &hidden) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let guard = Echo(saved);
        eprint!("Home passphrase: ");
        std::io::stderr().flush()?;
        // Wait for a canonical line without trapping shutdown in a blocking read.
        tokio::select! {
            biased;
            _ = interrupt.recv() => anyhow::bail!("Home passphrase entry cancelled"),
            _ = terminate.recv() => anyhow::bail!("Home passphrase entry cancelled"),
            ready = terminal.readable() => drop(ready?),
        }
        Some(guard)
    } else {
        None
    };
    let mut line = zeroize::Zeroizing::new(String::new());
    // At most 128 UTF-8 scalars, CRLF, and one byte to detect overflow.
    stdin.lock().take(515).read_line(&mut line)?;
    anyhow::ensure!(
        line.len() <= 514 && (12..=128).contains(&line.trim().chars().count()),
        "Use 12 to 128 characters"
    );
    Ok(line)
}

pub fn run_emergency(cmd: EmergencyCommand) -> anyhow::Result<()> {
    match cmd {
        EmergencyCommand::Rotate { reason } => {
            let data_dir = elastos_server::sources::default_data_dir();
            let _ = std::fs::create_dir_all(&data_dir);

            let store = Arc::new(capability::CapabilityStore::new());
            let audit_log = Arc::new(primitives::audit::AuditLog::new());
            let metrics = Arc::new(primitives::metrics::MetricsManager::new());
            let mut mgr = capability::CapabilityManager::load_or_generate(
                &data_dir, store, audit_log, metrics,
            );

            let new_pub = mgr.rotate_signing_key(&data_dir, &reason);
            println!("Signing key rotated.");
            println!("  New public key: {}", hex::encode(new_pub));
            println!("  Epoch advanced: all prior tokens invalidated.");
            println!("  Reason: {}", reason);
            println!();
            println!("Restart the runtime to apply the new key.");
        }
    }

    Ok(())
}
