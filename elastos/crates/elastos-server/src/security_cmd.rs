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

pub fn run_security(cmd: SecurityCommand) -> anyhow::Result<()> {
    #[cfg(not(unix))]
    {
        let _ = cmd;
        anyhow::bail!("Home archive key commands run on Unix");
    }
    #[cfg(unix)]
    {
        let data_dir = elastos_server::sources::default_data_dir();
        match cmd {
            SecurityCommand::Status => security_status(&data_dir),
            SecurityCommand::Lock => security_lock(&data_dir),
            SecurityCommand::Unlock | SecurityCommand::WrapKeys => security_unlock(&data_dir),
        }
    }
}

#[cfg(unix)]
fn security_status(data_dir: &std::path::Path) -> anyhow::Result<()> {
    if elastos_server::HomeKeyVault::is_unlocked(data_dir) {
        println!("Home archive key is unlocked.");
    } else {
        println!("Home archive key is locked.");
    }
    Ok(())
}

#[cfg(unix)]
fn security_lock(data_dir: &std::path::Path) -> anyhow::Result<()> {
    elastos_server::HomeKeyVault::lock(data_dir);
    println!("Home archive key is locked.");
    Ok(())
}

#[cfg(unix)]
fn security_unlock(data_dir: &std::path::Path) -> anyhow::Result<()> {
    let passphrase = read_home_passphrase()?;
    elastos_server::HomeKeyVault::unlock_home(data_dir, passphrase)?;
    println!("Home archive key is unlocked.");
    Ok(())
}

#[cfg(unix)]
fn read_home_passphrase() -> anyhow::Result<zeroize::Zeroizing<String>> {
    use std::io::{BufRead, Write};
    use zeroize::Zeroize;

    eprint!("Type the Home passphrase, then press Enter: ");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let passphrase = zeroize::Zeroizing::new(line.trim().to_owned());
    line.zeroize();
    Ok(passphrase)
}
