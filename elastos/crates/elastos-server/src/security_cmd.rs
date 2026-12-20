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
    // Ask every holder. One that is running but unreachable fails the command.
    let holders = elastos_server::runtime_control::running_home_key_holders(data_dir).await?;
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
    let mut attempted = 0usize;
    let mut failure = None;
    let mut lock_failures = Vec::new();
    for coords in &holders {
        // Count the holder before the POST. A timeout after the server
        // unlocked still has to be rolled back.
        attempted += 1;
        match post_one_home_security(&client, coords, action, passphrase.clone()).await {
            Ok(open) => {
                let checked = (|| {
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
                    Ok(())
                })();
                if let Err(error) = checked {
                    if action == "lock" {
                        lock_failures.push(error.to_string());
                    } else {
                        failure = Some(error);
                        break;
                    }
                }
            }
            Err(error) => {
                if action == "lock" {
                    lock_failures.push(error.to_string());
                } else {
                    failure = Some(error);
                    break;
                }
            }
        }
    }
    if action == "lock" && !lock_failures.is_empty() {
        anyhow::bail!(
            "Home lock was not confirmed by every holder: {}",
            lock_failures.join("; ")
        );
    }
    if let Some(error) = failure {
        if action == "unlock" || action == "wrap-keys" {
            let mut rollback = Vec::new();
            for coords in holders.iter().take(attempted) {
                match post_one_home_security(&client, coords, "lock", Default::default()).await {
                    Ok(false) => {}
                    Ok(true) => rollback.push("a holder stayed unlocked".to_string()),
                    Err(rollback_error) => rollback.push(rollback_error.to_string()),
                }
            }
            if !rollback.is_empty() {
                anyhow::bail!(
                    "{error}; Home remained unlocked after rollback: {}",
                    rollback.join("; ")
                );
            }
        }
        return Err(error);
    }
    report.ok_or_else(|| anyhow::anyhow!("Start Home first. This command needs a running Home."))
}

#[cfg(unix)]
struct PassphraseRequestBody(zeroize::Zeroizing<Vec<u8>>);

#[cfg(all(test, unix))]
static PASSPHRASE_OWNER_BODY_POSTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(unix)]
impl AsRef<[u8]> for PassphraseRequestBody {
    fn as_ref(&self) -> &[u8] {
        #[cfg(test)]
        if self.0.as_slice() == b"r18-owner-body" {
            PASSPHRASE_OWNER_BODY_POSTED.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        self.0.as_slice()
    }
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
    let body = axum::body::Bytes::from_owner(PassphraseRequestBody(zeroize::Zeroizing::new(
        passphrase.as_bytes().to_vec(),
    )));
    let response = client
        .post(base.join(&format!("api/security/{action}"))?)
        .header("Authorization", format!("Bearer {}", tokens.shell_token))
        .body(body)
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
    home_passphrase_from_stdin_line(&line)
}

#[cfg(unix)]
fn home_passphrase_from_stdin_line(line: &str) -> anyhow::Result<zeroize::Zeroizing<String>> {
    Ok(elastos_server::HomePassphrase::from_stdin_line(line)?.into_zeroizing())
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use axum::{http::StatusCode, response::IntoResponse, routing, Json, Router};
    use elastos_server::runtime_control::{write_runtime_coords, RuntimeCoords};

    async fn holder(
        health: StatusCode,
    ) -> (
        RuntimeCoords,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let token = || async { Json(serde_json::json!({ "token": "shell" })) };
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = hits.clone();
        let locked = move || {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async { Json(false) }
        };
        let app = Router::new()
            .route("/api/health", routing::get(move || async move { health }))
            .route("/api/auth/attach", routing::post(token))
            .route("/api/security/:action", routing::post(locked));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let coords = serde_json::json!({ "api_url": api_url, "attach_secret": "secret",
            "pid": std::process::id(), "runtime_kind": "gateway" });
        (serde_json::from_value(coords).unwrap(), hits)
    }

    /// Lock succeeds only when every running holder confirms it.
    #[tokio::test]
    async fn lock_fails_when_a_running_holder_cannot_be_asked() {
        let dir = tempfile::tempdir().unwrap();
        let lock = || post_running_home_security(dir.path(), "lock", Default::default());
        let none = lock().await.unwrap_err().to_string();
        assert!(none.starts_with("Start Home first"), "{none}");
        let (mut operator, operator_hits) = holder(StatusCode::OK).await;
        operator.runtime_kind = "operator".into();
        write_runtime_coords(&dir.path().join("runtime-coords.json"), &operator).unwrap();
        let gateway = dir.path().join("gateway-runtime-coords.json");
        let (gateway_coords, gateway_hits) = holder(StatusCode::OK).await;
        write_runtime_coords(&gateway, &gateway_coords).unwrap();
        assert!(!lock().await.unwrap(), "both holders confirm the lock");
        assert_eq!(operator_hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(gateway_hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        let (unreachable, _) = holder(StatusCode::SERVICE_UNAVAILABLE).await;
        write_runtime_coords(&gateway, &unreachable).unwrap();
        let error = lock().await.unwrap_err().to_string();
        assert!(error.contains("gateway process is running but did not answer"));
    }

    #[test]
    fn cli_counts_passphrase_characters_without_trimming_spaces() {
        let spaced = " twelve char";
        assert_eq!(spaced.chars().count(), 12);
        assert_eq!(spaced.trim().chars().count(), 11);
        let parsed = home_passphrase_from_stdin_line(&format!("{spaced}\n")).unwrap();
        assert_eq!(&*parsed, spaced);
        let trailing = "twelve chars ";
        let parsed = home_passphrase_from_stdin_line(&format!("{trailing}\r\n")).unwrap();
        assert_eq!(&*parsed, trailing);
        assert_eq!(
            &*home_passphrase_from_stdin_line("twelve chars\r\r\n").unwrap(),
            "twelve chars\r"
        );
        assert_eq!(
            home_passphrase_from_stdin_line("eleven char\n")
                .unwrap_err()
                .to_string(),
            "use at least 12 characters"
        );
        assert_eq!(
            &*home_passphrase_from_stdin_line("twelve chars\n").unwrap(),
            "twelve chars"
        );
        let long = "a".repeat(4097);
        assert_eq!(
            home_passphrase_from_stdin_line(&long)
                .unwrap_err()
                .to_string(),
            "Home passphrase is too long"
        );
    }

    async fn holder_actions(
        unlock_open: bool,
    ) -> (
        RuntimeCoords,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let token = || async { Json(serde_json::json!({ "token": "shell" })) };
        let unlock_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let lock_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let unlock_seen = unlock_hits.clone();
        let lock_seen = lock_hits.clone();
        let app = Router::new()
            .route(
                "/api/health",
                routing::get(move || async move { StatusCode::OK }),
            )
            .route("/api/auth/attach", routing::post(token))
            .route(
                "/api/security/:action",
                routing::post(
                    move |axum::extract::Path(action): axum::extract::Path<String>| {
                        let unlock_seen = unlock_seen.clone();
                        let lock_seen = lock_seen.clone();
                        async move {
                            if action == "lock" {
                                lock_seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                Json(false)
                            } else {
                                unlock_seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                Json(unlock_open)
                            }
                        }
                    },
                ),
            );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let coords = serde_json::json!({ "api_url": api_url, "attach_secret": "secret",
            "pid": std::process::id(), "runtime_kind": "gateway" });
        (
            serde_json::from_value(coords).unwrap(),
            unlock_hits,
            lock_hits,
        )
    }

    /// A later holder that stays locked must not leave the first holder open.
    #[tokio::test]
    async fn unlock_rolls_back_when_a_later_holder_stays_locked() {
        let dir = tempfile::tempdir().unwrap();
        let gateway = dir.path().join("gateway-runtime-coords.json");
        let (gateway_coords, gateway_unlocks, gateway_locks) = holder_actions(true).await;
        write_runtime_coords(&gateway, &gateway_coords).unwrap();
        let (mut operator, operator_unlocks, _) = holder_actions(false).await;
        operator.runtime_kind = "operator".into();
        write_runtime_coords(&dir.path().join("runtime-coords.json"), &operator).unwrap();
        let error = post_running_home_security(
            dir.path(),
            "unlock",
            zeroize::Zeroizing::new("twelve chars".into()),
        )
        .await
        .unwrap_err()
        .to_string();
        assert_eq!(error, "Home stayed locked.");
        assert_eq!(gateway_unlocks.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            operator_unlocks.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(
            gateway_locks.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the first holder stayed unlocked"
        );

        let dir = tempfile::tempdir().unwrap();
        let gateway = dir.path().join("gateway-runtime-coords.json");
        let (gateway_coords, _, gateway_locks) = holder_actions(true).await;
        write_runtime_coords(&gateway, &gateway_coords).unwrap();
        let (mut operator, _, _) = holder_actions(false).await;
        operator.runtime_kind = "operator".into();
        write_runtime_coords(&dir.path().join("runtime-coords.json"), &operator).unwrap();
        let error = post_running_home_security(
            dir.path(),
            "wrap-keys",
            zeroize::Zeroizing::new("twelve chars".into()),
        )
        .await
        .unwrap_err()
        .to_string();
        assert_eq!(error, "Home stayed locked.");
        assert_eq!(
            gateway_locks.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "wrap-keys left the first holder unlocked"
        );
    }

    async fn holder_fault(
        unlock_status: StatusCode,
        lock_open: bool,
        lock_status: StatusCode,
    ) -> (
        RuntimeCoords,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let token = || async { Json(serde_json::json!({ "token": "shell" })) };
        let unlock_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let lock_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let unlock_seen = unlock_hits.clone();
        let lock_seen = lock_hits.clone();
        let app = Router::new()
            .route("/api/health", routing::get(|| async { StatusCode::OK }))
            .route("/api/auth/attach", routing::post(token))
            .route(
                "/api/security/:action",
                routing::post(
                    move |axum::extract::Path(action): axum::extract::Path<String>| {
                        let unlock_seen = unlock_seen.clone();
                        let lock_seen = lock_seen.clone();
                        async move {
                            if action == "lock" {
                                lock_seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                if lock_status.is_success() {
                                    (lock_status, Json(lock_open)).into_response()
                                } else {
                                    lock_status.into_response()
                                }
                            } else {
                                unlock_seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                if unlock_status.is_success() {
                                    (unlock_status, Json(true)).into_response()
                                } else {
                                    unlock_status.into_response()
                                }
                            }
                        }
                    },
                ),
            );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let coords = serde_json::json!({ "api_url": api_url, "attach_secret": "secret",
            "pid": std::process::id(), "runtime_kind": "gateway" });
        (
            serde_json::from_value(coords).unwrap(),
            unlock_hits,
            lock_hits,
        )
    }

    #[tokio::test]
    async fn unlock_rolls_back_every_attempted_holder_after_transport_error() {
        let dir = tempfile::tempdir().unwrap();
        let gateway = dir.path().join("gateway-runtime-coords.json");
        let (gateway_coords, _, gateway_locks) =
            holder_fault(StatusCode::OK, false, StatusCode::OK).await;
        write_runtime_coords(&gateway, &gateway_coords).unwrap();
        let (mut operator, operator_locks) = holder_drop_on_security().await;
        operator.runtime_kind = "operator".into();
        write_runtime_coords(&dir.path().join("runtime-coords.json"), &operator).unwrap();
        let error = post_running_home_security(
            dir.path(),
            "unlock",
            zeroize::Zeroizing::new("twelve chars".into()),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            !error.contains("Home declined unlock"),
            "transport drop must not look like HTTP 500: {error}"
        );
        assert_eq!(gateway_locks.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(operator_locks.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    async fn holder_drop_on_security() -> (
        RuntimeCoords,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let lock_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let lock_seen = lock_hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let lock_seen = lock_seen.clone();
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = vec![0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]);
                    if request.starts_with("GET /api/health") {
                        let _ = socket
                            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
                            .await;
                    } else if request.contains("POST /api/auth/attach") {
                        let body = r#"{"token":"shell"}"#;
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = socket.write_all(reply.as_bytes()).await;
                    } else if request.contains("POST /api/security/lock") {
                        lock_seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let _ = socket
                            .write_all(
                                b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 5\r\n\r\nfalse",
                            )
                            .await;
                    } else {
                        drop(socket);
                    }
                });
            }
        });
        let coords = serde_json::json!({ "api_url": api_url, "attach_secret": "secret",
            "pid": std::process::id(), "runtime_kind": "operator" });
        (serde_json::from_value(coords).unwrap(), lock_hits)
    }

    #[tokio::test]
    async fn cli_unlock_posts_the_exact_passphrase_through_running_holders() {
        let dir = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let seen_body = seen.clone();
        let app = Router::new()
            .route("/api/health", routing::get(|| async { StatusCode::OK }))
            .route(
                "/api/auth/attach",
                routing::post(|| async { Json(serde_json::json!({ "token": "shell" })) }),
            )
            .route(
                "/api/security/:action",
                routing::post(move |body: axum::body::Bytes| {
                    let seen_body = seen_body.clone();
                    async move {
                        *seen_body.lock().unwrap() = body.to_vec();
                        Json(true)
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let coords = serde_json::json!({ "api_url": api_url, "attach_secret": "secret",
            "pid": std::process::id(), "runtime_kind": "gateway" });
        write_runtime_coords(
            &dir.path().join("gateway-runtime-coords.json"),
            &serde_json::from_value(coords).unwrap(),
        )
        .unwrap();
        let parsed = home_passphrase_from_stdin_line("  twelve chars  \r\n").unwrap();
        assert!(post_running_home_security(dir.path(), "unlock", parsed)
            .await
            .unwrap());
        assert_eq!(&*seen.lock().unwrap(), b"  twelve chars  ");
        let parsed = home_passphrase_from_stdin_line("twelve chars\r\r\n").unwrap();
        assert!(post_running_home_security(dir.path(), "unlock", parsed)
            .await
            .unwrap());
        assert_eq!(&*seen.lock().unwrap(), b"twelve chars\r");
        PASSPHRASE_OWNER_BODY_POSTED.store(false, std::sync::atomic::Ordering::SeqCst);
        let parsed = home_passphrase_from_stdin_line("r18-owner-body\n").unwrap();
        assert!(post_running_home_security(dir.path(), "unlock", parsed)
            .await
            .unwrap());
        assert_eq!(&*seen.lock().unwrap(), b"r18-owner-body");
        assert!(
            PASSPHRASE_OWNER_BODY_POSTED.load(std::sync::atomic::Ordering::SeqCst),
            "unlock must send the passphrase from the zeroizing request owner"
        );
    }

    #[tokio::test]
    async fn unlock_reports_residual_unlock_when_rollback_fails() {
        let dir = tempfile::tempdir().unwrap();
        let gateway = dir.path().join("gateway-runtime-coords.json");
        let (gateway_coords, _, _) = holder_fault(StatusCode::OK, true, StatusCode::OK).await;
        write_runtime_coords(&gateway, &gateway_coords).unwrap();
        let (mut operator, _, _) = holder_actions(false).await;
        operator.runtime_kind = "operator".into();
        write_runtime_coords(&dir.path().join("runtime-coords.json"), &operator).unwrap();
        let error = post_running_home_security(
            dir.path(),
            "unlock",
            zeroize::Zeroizing::new("twelve chars".into()),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("Home remained unlocked after rollback"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn lock_asks_every_holder_after_the_first_failure() {
        let dir = tempfile::tempdir().unwrap();
        let gateway = dir.path().join("gateway-runtime-coords.json");
        let (gateway_coords, _, gateway_locks) =
            holder_fault(StatusCode::OK, false, StatusCode::INTERNAL_SERVER_ERROR).await;
        write_runtime_coords(&gateway, &gateway_coords).unwrap();
        let (mut operator, _, operator_locks) =
            holder_fault(StatusCode::OK, false, StatusCode::OK).await;
        operator.runtime_kind = "operator".into();
        write_runtime_coords(&dir.path().join("runtime-coords.json"), &operator).unwrap();
        let error = post_running_home_security(dir.path(), "lock", Default::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("Home lock was not confirmed"), "{error}");
        assert_eq!(gateway_locks.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(operator_locks.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
