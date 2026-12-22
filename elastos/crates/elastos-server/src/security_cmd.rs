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
    /// Set the Home passphrase and wrap this Home's keys with it
    WrapKeys {
        /// Go on without a saved Recovery Kit. If you lose the passphrase, your
        /// private files and built-in Wallet accounts are lost for good.
        #[arg(long)]
        without_recovery_kit: bool,
        /// You have the file of the Recovery Kit that Home made.
        #[arg(long, conflicts_with = "without_recovery_kit")]
        recovery_kit_saved: bool,
    },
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
    let gateway = read_attachable_runtime_coords(&dir, AttachableRuntimeKind::Gateway).await;
    let Some(coords) = gateway else {
        // A Home that runs without its pages has no passkey sign-in.
        let coords = read_attachable_runtime_coords(&dir, AttachableRuntimeKind::Operator)
            .await
            .ok_or_else(|| {
                anyhow::anyhow!("Start Home first. This command needs a running Home.")
            })?;
        return run_local_security(&coords, cmd).await;
    };
    let base =
        LoopbackHttpBaseUrl::parse(coords.home_url.strip_suffix("/home/").unwrap_or_default())?;
    let client = elastos_server::tls_provider::reqwest_client_builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(60))
        .build()?;
    // Before the first passkey there is no owner to approve the command.
    if !matches!(cmd, SecurityCommand::Status) && !home_has_owner(&client, &base).await {
        return run_local_security(&coords, cmd).await;
    }
    let action = match cmd {
        SecurityCommand::Status => "lock-status",
        SecurityCommand::Lock => "lock",
        SecurityCommand::Unlock => "unlock",
        SecurityCommand::WrapKeys { .. } => "wrap-keys",
    };
    let (without_recovery_kit, recovery_kit_saved) = match cmd {
        SecurityCommand::WrapKeys {
            without_recovery_kit,
            recovery_kit_saved,
        } => (without_recovery_kit, recovery_kit_saved),
        _ => (false, false),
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
                without_recovery_kit: bool,
                recovery_kit_saved: bool,
            }
            let line = read_passphrase().await?;
            let phrase = elastos_server::HomePassphrase::from_stdin_line(&line)?;
            request.json(&Input {
                passphrase: phrase.as_str(),
                without_recovery_kit,
                recovery_kit_saved,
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

/// Anything but a clear "no owner yet" asks for the passkey.
#[cfg(unix)]
async fn home_has_owner(
    client: &reqwest::Client,
    base: &elastos_server::local_http::LoopbackHttpBaseUrl,
) -> bool {
    let status = async {
        let url = base.join("/api/auth/passkey/status").ok()?;
        let origin = url.origin().ascii_serialization();
        let response = client.get(url).header("origin", origin).send().await.ok()?;
        response.json::<serde_json::Value>().await.ok()
    };
    status
        .await
        .is_none_or(|status| status["setup_completed"] != serde_json::Value::Bool(false))
}

/// The private command listener of a Home that has no owner passkey to ask.
#[cfg(unix)]
async fn run_local_security(
    coords: &elastos_server::runtime_control::RuntimeCoords,
    cmd: SecurityCommand,
) -> anyhow::Result<()> {
    let (action, body) = match cmd {
        SecurityCommand::Status => ("status", Vec::new()),
        SecurityCommand::Lock => ("lock", Vec::new()),
        SecurityCommand::Unlock => ("unlock", exact_passphrase().await?),
        SecurityCommand::WrapKeys { .. } => ("wrap-keys", exact_passphrase().await?),
    };
    let tokens = elastos_server::runtime_control::attach_to_runtime(coords).await?;
    let base = elastos_server::local_http::LoopbackHttpBaseUrl::parse(&coords.api_url)?;
    let response = elastos_server::tls_provider::reqwest_client_builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(60))
        .build()?
        .post(base.join(&format!("/api/security/{action}"))?)
        .bearer_auth(&tokens.shell_token)
        .body(axum::body::Bytes::from_owner(zeroize::Zeroizing::new(body)))
        .send()
        .await?;
    if !response.status().is_success() {
        return Err(security_refusal(action, response).await);
    }
    let home = response.json::<serde_json::Value>().await?;
    let mut shown = serde_json::json!({ "locked": home["open"] != true });
    // The files are open, and only the wallet is not. This says why.
    if let Some(reason) = home.get("wallet_closed") {
        shown["wallet_closed"] = reason.clone();
    }
    println!("{shown}");
    Ok(())
}

#[cfg(unix)]
async fn exact_passphrase() -> anyhow::Result<Vec<u8>> {
    let line = read_passphrase().await?;
    let phrase = elastos_server::HomePassphrase::from_stdin_line(&line)?;
    Ok(phrase.as_str().as_bytes().to_vec())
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
        (503, "This version of Home cannot unlock with a passphrase."),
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

#[cfg(all(unix, test))]
#[tokio::test]
async fn partial_terminal_passphrase_remains_interruptible() {
    use std::fs::File;
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::time::{Duration, Instant};

    if let Ok(mode) = std::env::var("HOME_PASSPHRASE_PTY_CHILD") {
        let result = read_passphrase().await;
        if mode == "complete" {
            assert!(matches!(result, Ok(line) if *line == "partial input\n"));
        } else {
            assert!(
                matches!(result, Err(err) if err.to_string() == "Home passphrase entry cancelled")
            );
        }
        return;
    }

    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty writes two fresh descriptors. Each File takes ownership once.
    let (mut master, slave) = unsafe {
        let null = std::ptr::null_mut();
        assert_eq!(
            libc::openpty(
                &mut master,
                &mut slave,
                null,
                std::ptr::null_mut(),
                std::ptr::null_mut()
            ),
            0
        );
        (File::from_raw_fd(master), File::from_raw_fd(slave))
    };
    let settings = || unsafe {
        // SAFETY: the slave remains open and tcgetattr succeeded before reading.
        let mut attrs = std::mem::MaybeUninit::uninit();
        assert_eq!(libc::tcgetattr(slave.as_raw_fd(), attrs.as_mut_ptr()), 0);
        (
            attrs.assume_init().c_lflag,
            libc::fcntl(slave.as_raw_fd(), libc::F_GETFL),
        )
    };
    let initial = settings();
    assert_ne!(initial.0 & libc::ECHO, 0);
    for mode in ["interrupt", "terminate", "complete"] {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "security_cmd::partial_terminal_passphrase_remains_interruptible",
                "--nocapture",
            ])
            .env("HOME_PASSPHRASE_PTY_CHILD", mode)
            .stdin(slave.try_clone().unwrap())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while settings().0 & libc::ECHO != 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        // Ctrl-D makes a partial canonical line readable without a newline.
        master.write_all(b"partial\x04").unwrap();
        std::thread::sleep(Duration::from_millis(100));
        use nix::{
            sys::signal::{kill, Signal},
            unistd::Pid,
        };
        let pid = Pid::from_raw(child.id() as i32);
        match mode {
            "interrupt" => kill(pid, Signal::SIGINT).unwrap(),
            "terminate" => kill(pid, Signal::SIGTERM).unwrap(),
            _ => master.write_all(b" input\n").unwrap(),
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("partial passphrase timed out during {mode}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(child.wait().unwrap().success());
        assert_eq!(settings(), initial);
    }
}

#[cfg(unix)]
async fn read_passphrase() -> anyhow::Result<zeroize::Zeroizing<String>> {
    use nix::fcntl::{fcntl, FcntlArg, OFlag};
    use std::io::{BufRead, IsTerminal, Read, Write};
    struct TerminalSettings(libc::termios, OFlag);
    impl Drop for TerminalSettings {
        fn drop(&mut self) {
            let _ = fcntl(std::io::stdin(), FcntlArg::F_SETFL(self.1));
            // SAFETY: restore the settings read from the same open terminal.
            unsafe {
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0);
            }
            eprintln!();
        }
    }
    // At most 128 UTF-8 scalars, CRLF, and one byte to detect overflow.
    const LIMIT: usize = 515;
    let mut line = zeroize::Zeroizing::new(String::with_capacity(LIMIT));
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        use tokio::signal::unix::{signal, SignalKind};
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        let flags = OFlag::from_bits_retain(fcntl(&stdin, FcntlArg::F_GETFL)?);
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
        let _guard = TerminalSettings(saved, flags);
        fcntl(&stdin, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
        let terminal = tokio::io::unix::AsyncFd::new(stdin)?;
        eprint!("Home passphrase: ");
        std::io::stderr().flush()?;
        // Ctrl-D can deliver part of a line. Keep both signals live until
        // newline or EOF, and decode only after joining any split UTF-8.
        let mut bytes = zeroize::Zeroizing::new([0u8; LIMIT]);
        let mut used = 0;
        while used < LIMIT {
            let count = tokio::select! {
                biased;
                _ = interrupt.recv() => anyhow::bail!("Home passphrase entry cancelled"),
                _ = terminate.recv() => anyhow::bail!("Home passphrase entry cancelled"),
                result = terminal.async_io(tokio::io::Interest::READABLE, |fd| {
                    nix::unistd::read(fd, &mut bytes[used..]).map_err(std::io::Error::from)
                }) => match result {
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    result => result?,
                },
            };
            if count == 0 {
                break;
            }
            if let Some(end) = bytes[used..used + count].iter().position(|b| *b == b'\n') {
                used += end + 1;
                break;
            }
            used += count;
        }
        line.push_str(std::str::from_utf8(&bytes[..used])?);
    } else {
        stdin.lock().take(LIMIT as u64).read_line(&mut line)?;
    }
    anyhow::ensure!(
        line.len() < LIMIT && elastos_server::HomePassphrase::from_stdin_line(&line).is_ok(),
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
