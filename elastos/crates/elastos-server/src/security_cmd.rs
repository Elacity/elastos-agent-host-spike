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
    /// Show this command's Home key vault status
    Status,
    /// Unlock this command's Home key vault with a passphrase
    Unlock,
    /// Lock this command's Home key vault
    Lock,
    /// Wrap a plaintext recovery key and remove that file
    #[command(name = "wrap-keys")]
    WrapKeys,
}

pub fn run_security(cmd: SecurityCommand) -> anyhow::Result<()> {
    use elastos_server::api::home_lock_gateway as home;
    let dir = elastos_server::sources::default_data_dir();
    let grant = cli_grant();
    if !matches!(cmd, SecurityCommand::Status) {
        home::authorize_cli_mutation(&dir, grant.as_ref())?;
    }
    let status = match cmd {
        SecurityCommand::Status => home::home_lock_status(&dir)?,
        SecurityCommand::Unlock => home::unlock_home(&dir, read_passphrase()?)?,
        SecurityCommand::Lock => home::lock_home(
            &dir,
            grant.as_ref().map(|grant| grant.principal_id.as_str()),
        )?,
        SecurityCommand::WrapKeys => home::wrap_legacy_keys(&dir, read_passphrase()?)?,
    };
    println!("{}", serde_json::to_string(&status)?);
    Ok(())
}

fn cli_grant() -> Option<elastos_server::api::home_lock_gateway::SecurityCliGrant> {
    use elastos_server::api::gateway::{
        HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV, HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV,
        HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV, HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV,
    };
    let read = |key| {
        std::env::var(key)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    Some(elastos_server::api::home_lock_gateway::SecurityCliGrant {
        principal_id: read(HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV)?,
        session_id: read(HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV)?,
        proof_binding_id: read(HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV)?,
        grant_id: read(HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV)?,
    })
}

fn read_passphrase() -> anyhow::Result<zeroize::Zeroizing<String>> {
    use std::io::{BufRead, Write};
    use zeroize::Zeroize;
    eprint!("Home passphrase: ");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let passphrase = zeroize::Zeroizing::new(line.trim_end_matches(['\n', '\r']).to_string());
    line.zeroize();
    Ok(passphrase)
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
