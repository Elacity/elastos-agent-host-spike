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

#[derive(Subcommand)]
pub enum SecurityCommand {
    /// Show whether this Home's archive key is open
    Status,
    /// Open this Home's archive key. The passphrase is read from stdin.
    Unlock,
    /// Close this Home's archive key
    Lock,
    /// Wrap a new or legacy archive key. The passphrase is read from stdin.
    #[command(name = "wrap-keys")]
    WrapKeys,
}

pub async fn run_security(cmd: SecurityCommand) -> anyhow::Result<()> {
    #[cfg(not(unix))]
    {
        let _ = cmd;
        anyhow::bail!("Home archive key commands run on Unix");
    }
    #[cfg(unix)]
    {
        let data_dir = elastos_server::sources::default_data_dir();
        let (action, passphrase) = match cmd {
            SecurityCommand::Status => ("status", Default::default()),
            SecurityCommand::Lock => ("lock", Default::default()),
            SecurityCommand::Unlock => ("unlock", read_home_passphrase()?),
            SecurityCommand::WrapKeys => ("wrap-keys", read_home_passphrase()?),
        };
        let open = post_running_home_security(&data_dir, action, passphrase).await?;
        println!(
            "Home archive key is {}.",
            if open { "unlocked" } else { "locked" }
        );
        Ok(())
    }
}

#[cfg(unix)]
async fn post_running_home_security(
    data_dir: &std::path::Path,
    action: &str,
    passphrase: zeroize::Zeroizing<String>,
) -> anyhow::Result<bool> {
    use elastos_server::runtime_control::{read_attachable_runtime_coords, AttachableRuntimeKind};
    let mut holders = Vec::new();
    if let Some(coords) =
        read_attachable_runtime_coords(data_dir, AttachableRuntimeKind::Gateway).await
    {
        holders.push(coords);
    }
    if let Some(coords) =
        read_attachable_runtime_coords(data_dir, AttachableRuntimeKind::Operator).await
    {
        holders.push(coords);
    }
    anyhow::ensure!(
        !holders.is_empty(),
        "Start Home first. This command needs a running Home."
    );
    // Attach uses a 5s deadline. The security POST uses 30s. Attach finishes
    // before the POST starts, so the two deadlines stay sequential.
    let client = elastos_server::tls_provider::reqwest_client_builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let mut report = None;
    let mut contacted = 0usize;
    for coords in &holders {
        match post_one_home_security(&client, coords, action, passphrase.clone()).await {
            Ok(open) => {
                contacted += 1;
                anyhow::ensure!(
                    (action != "unlock" && action != "wrap-keys") || open,
                    "Home stayed locked."
                );
                anyhow::ensure!(action != "lock" || !open, "Home stayed unlocked.");
                if report
                    .replace(open)
                    .is_some_and(|previous| previous != open)
                {
                    anyhow::bail!(
                        "Home archive key state is mixed. One process is locked and another is unlocked. Run `elastos security lock` or `elastos security unlock`."
                    );
                }
            }
            Err(error) => {
                if action == "unlock" || action == "wrap-keys" {
                    for coords in holders.iter().take(contacted) {
                        let _ = post_one_home_security(&client, coords, "lock", Default::default())
                            .await;
                    }
                }
                return Err(error);
            }
        }
    }
    report.ok_or_else(|| anyhow::anyhow!("Start Home first. This command needs a running Home."))
}

#[cfg(unix)]
async fn post_one_home_security(
    client: &reqwest::Client,
    coords: &elastos_server::runtime_control::RuntimeCoords,
    action: &str,
    passphrase: zeroize::Zeroizing<String>,
) -> anyhow::Result<bool> {
    use elastos_server::runtime_control::attach_to_runtime;
    let tokens = attach_to_runtime(coords).await?;
    let base = elastos_server::local_http::LoopbackHttpBaseUrl::parse(&coords.api_url)?;
    let response = client
        .post(base.join(&format!("api/security/{action}"))?)
        .header("Authorization", format!("Bearer {}", tokens.shell_token))
        .body(passphrase.to_string())
        .send()
        .await?;
    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        anyhow::bail!("Home declined {action} ({status}). {text}");
    }
    Ok(response.json::<bool>().await?)
}

#[cfg(unix)]
fn read_home_passphrase() -> anyhow::Result<zeroize::Zeroizing<String>> {
    use std::io::{BufRead, IsTerminal, Read, Write};
    let stdin = std::io::stdin();
    let terminal = stdin.is_terminal();
    let _guard = if terminal {
        Some(hide_stdin_echo()?)
    } else {
        None
    };
    if terminal {
        eprint!("Type the Home passphrase, then press Enter: ");
        std::io::stderr().flush()?;
    }
    let mut line = zeroize::Zeroizing::new(String::with_capacity(4097));
    stdin.lock().take(4097).read_line(&mut line)?;
    if terminal {
        eprintln!();
    }
    anyhow::ensure!(line.len() <= 4096, "Home passphrase is too long");
    anyhow::ensure!(
        line.trim().chars().count() >= 12,
        "use at least 12 characters"
    );
    Ok(line)
}

#[cfg(unix)]
fn hide_stdin_echo() -> anyhow::Result<TermiosRestore> {
    let mut saved = std::mem::MaybeUninit::<libc::termios>::uninit();
    if unsafe { libc::tcgetattr(libc::STDIN_FILENO, saved.as_mut_ptr()) } != 0 {
        anyhow::bail!("Could not disable terminal echo.");
    }
    let saved = unsafe { saved.assume_init() };
    let mut hidden = saved;
    hidden.c_lflag &= !(libc::ECHO | libc::ECHONL);
    if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &hidden) } != 0 {
        anyhow::bail!("Could not disable terminal echo.");
    }
    Ok(TermiosRestore(saved))
}

#[cfg(unix)]
struct TermiosRestore(libc::termios);

#[cfg(unix)]
impl Drop for TermiosRestore {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0);
        }
    }
}
