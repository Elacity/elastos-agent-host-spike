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
            SecurityCommand::Unlock | SecurityCommand::WrapKeys => {
                ("unlock", read_home_passphrase()?)
            }
        };
        let open = elastos_server::runtime_control::gateway_security(&data_dir, action, passphrase)
            .await?;
        println!(
            "Home archive key is {}.",
            if open { "unlocked" } else { "locked" }
        );
        Ok(())
    }
}

#[cfg(unix)]
fn read_home_passphrase() -> anyhow::Result<zeroize::Zeroizing<String>> {
    use std::io::{BufRead, IsTerminal, Read, Write};
    let stdin = std::io::stdin();
    let guard = if stdin.is_terminal() {
        let guard = elastos_server::runtime_control::hide_stdin_echo()
            .ok_or_else(|| anyhow::anyhow!("Could not disable terminal echo."))?;
        eprint!("Type the Home passphrase, then press Enter: ");
        std::io::stderr().flush()?;
        Some(guard)
    } else {
        None
    };
    let mut line = zeroize::Zeroizing::new(String::with_capacity(4097));
    stdin.lock().take(4097).read_line(&mut line)?;
    if guard.is_some() {
        eprintln!();
    }
    anyhow::ensure!(line.len() <= 4096, "Home passphrase is too long");
    anyhow::ensure!(
        line.trim().chars().count() >= 12,
        "use at least 12 characters"
    );
    Ok(line)
}
