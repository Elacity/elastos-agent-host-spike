use clap::Subcommand;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use elastos_runtime::{capability, primitives};

#[derive(Subcommand)]
pub enum TlsCommand {
    /// Show where the certificate of `elastos serve --capsule` is, and why nobody has to trust it
    Trust,
    /// Regenerate leaf certificate (e.g., after IP change)
    Regen,
}

#[derive(Subcommand)]
pub enum EmergencyCommand {
    /// Give Home a new signing key. After a restart of Home all permissions end. It signs nobody out
    Rotate {
        /// Reason for the emergency rotation
        #[arg(long, default_value = "key compromise")]
        reason: String,
        /// Rotate even when Home cannot add this to its audit record
        #[arg(long)]
        without_record: bool,
    },
}

pub fn run_tls(tls_cmd: TlsCommand) -> anyhow::Result<()> {
    let data_dir = dirs::data_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp/elastos"))
        .join("elastos");
    match tls_cmd {
        TlsCommand::Trust => {
            println!("{}", elastos_tls::certificate_notice(&data_dir));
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
    /// Check this Home's signed audit record, or a signed review of the program's source
    ///
    /// Without a file, it checks the record this Home keeps of sign-ins, approvals and other
    /// security events. It only reads, so Home may be running. A changed, removed or reordered
    /// record is refused.
    ///
    /// With a file, it checks a signed security review against a source folder.
    VerifyAudit {
        /// Signed review record to check against a source folder
        #[arg(requires = "custodians")]
        file: Option<PathBuf>,
        /// Source folder that the review covers
        #[arg(long, value_name = "DIR", default_value = ".", requires = "file")]
        repo: PathBuf,
        /// Public key of the person who signs reviews (repeat for more than one)
        #[arg(long = "custodian", value_name = "KEY", requires = "file")]
        custodians: Vec<String>,
    },
    /// Read a finished security review and sign it with your own key
    ///
    /// It shows what you are about to sign and waits for your answer. Nothing is signed when
    /// the review does not match the source folder.
    SignReview {
        /// Review record to sign
        record: PathBuf,
        /// Source folder that the review covers
        #[arg(long, value_name = "DIR", default_value = ".")]
        repo: PathBuf,
        /// File with your signing key
        #[arg(long, value_name = "FILE")]
        key: PathBuf,
        /// Signed review file to write
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
    },
}

enum HomeLockCommand {
    Status,
    Unlock,
    Lock,
    WrapKeys {
        without_recovery_kit: bool,
        recovery_kit_saved: bool,
    },
}

pub async fn run_security(cmd: SecurityCommand) -> anyhow::Result<()> {
    match cmd {
        SecurityCommand::Status => run_home_lock_security(HomeLockCommand::Status).await,
        SecurityCommand::Unlock => run_home_lock_security(HomeLockCommand::Unlock).await,
        SecurityCommand::Lock => run_home_lock_security(HomeLockCommand::Lock).await,
        SecurityCommand::WrapKeys {
            without_recovery_kit,
            recovery_kit_saved,
        } => {
            run_home_lock_security(HomeLockCommand::WrapKeys {
                without_recovery_kit,
                recovery_kit_saved,
            })
            .await
        }
        SecurityCommand::VerifyAudit {
            file,
            repo,
            custodians,
        } => match file {
            Some(file) => run_verify_audit(&file, &repo, &custodians),
            None => run_verify_home_audit(),
        },
        SecurityCommand::SignReview {
            record,
            repo,
            key,
            out,
        } => run_sign_review(&record, &repo, key, &out),
    }
}

fn run_verify_home_audit() -> anyhow::Result<()> {
    let dir = elastos_server::sources::default_data_dir();
    let record = elastos_server::home_audit::check_home_audit(&dir)
        .map_err(|error| anyhow::anyhow!(elastos_server::home_audit::not_intact(&error)))?;
    println!(
        "This Home's audit record is intact: no kept record was changed, removed or reordered.\n\
         \x20 Records:      {} to {}\n\
         \x20 Owner's own:  {}\n\
         \x20 Last record:  {}, {}\n\
         \x20 Check value:  {}\n\
         \x20 Signing key:  {}\n\
         Write down the last record number, the check value and the numbers of the owner's own records. If a later check shows a lower number, older files were put back.",
        record.first,
        record.last,
        match record.owners {
            Some((count, first, last)) => format!("{count} from before, {first} to {last}"),
            None => "none from before".to_string(),
        } + &record.owners_lost_at.map_or_else(String::new, |at| {
            format!(". On {at} Home noted that the list was missing, or older than it was")
        }),
        record.last_type,
        record.last_at,
        record.check_value,
        record
            .signer
            .strip_prefix("did:key:")
            .unwrap_or(&record.signer),
    );
    Ok(())
}

fn read_envelope_file(path: &Path) -> anyhow::Result<Vec<u8>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    let file = options
        .open(path)
        .map_err(|err| anyhow::anyhow!("Cannot open audit envelope '{}': {err}", path.display()))?;
    let meta = file.metadata().map_err(|err| {
        anyhow::anyhow!("Cannot inspect audit envelope '{}': {err}", path.display())
    })?;
    anyhow::ensure!(
        meta.is_file(),
        "Audit envelope '{}' must be a regular file",
        path.display()
    );
    let max_bytes = elastos_server::signature_envelope::MAX_REVIEW_BYTES;
    let fits = |bytes: u64| {
        let large = "Audit envelope exceeds";
        anyhow::ensure!(bytes <= max_bytes as u64, "{large} {max_bytes} bytes");
        Ok(())
    };
    // A file that is too large is not read. One that grows meanwhile ends one byte later.
    fits(meta.len())?;
    let mut bytes = Vec::new();
    (&file)
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| anyhow::anyhow!("Cannot read audit envelope '{}': {err}", path.display()))?;
    fits(bytes.len() as u64)?;
    Ok(bytes)
}

/// Who read and who judged each area, who declined, and what no area contains.
fn who_reviewed(
    record: &elastos_server::audit_record::SecurityAuditRecordV1,
    outside: &[(String, usize)],
) -> String {
    use std::fmt::Write as _;
    let mut text = String::new();
    if !record.declined.is_empty() {
        let declined = record.declined.join(", ");
        let _ = writeln!(text, "Asked, but declined to review: {declined}");
    }
    text.push_str("\nAreas of the source, and who read them:\n");
    for s in &record.surfaces {
        let _ = writeln!(text, "  {}: {} files", s.name, s.files.len());
        for (family, row) in record.readers(&s.name) {
            let role = if row.is_judge() {
                "judged it"
            } else {
                "read it, but may not judge its own work"
            };
            let repaired = if row.repaired { ", with repairs" } else { "" };
            let share = row.written_percent;
            let _ = writeln!(text, "    {family} {role} (wrote {share} %{repaired})");
        }
    }
    let _ = writeln!(
        text,
        "Not covered: {}.",
        elastos_server::audit_record::NOT_COVERED
    );
    text.push_str("Trusted files in no area, by reason:\n");
    for (reason, files) in outside {
        let _ = writeln!(text, "  {reason}: {files}");
    }
    text
}

/// The review in plain words, as the person who signs it reads it.
fn review_summary(
    record: &elastos_server::audit_record::SecurityAuditRecordV1,
    outside: &[(String, usize)],
) -> String {
    use std::fmt::Write as _;
    let mut text = format!(
        "You are about to sign the internal security review of ElastOS.\n\n\
         Reviewed commit: {}\n\nReports, each with the verdict PASS:\n",
        record.commit
    );
    for r in &record.reviewers {
        let _ = writeln!(text, "  {} ({}): {}", r.family, r.model, r.report_path);
    }
    text.push_str(&who_reviewed(record, outside));
    let (open, fixed): (Vec<_>, Vec<_>) = record
        .findings
        .iter()
        .partition(|f| f.status == "AcceptedFollowUp");
    let _ = writeln!(text, "\nFindings that stay open ({}):", open.len());
    for f in open {
        let issue = f.tracking_issue.as_deref().unwrap_or("-");
        let _ = writeln!(text, "  {}: {} (followed up in {issue})", f.severity, f.id);
    }
    let _ = writeln!(text, "\nFindings that are fixed ({}):", fixed.len());
    for f in fixed {
        let test = f.regression_test.as_deref().unwrap_or("-");
        let _ = writeln!(text, "  {}: {} (test {test})", f.severity, f.id);
    }
    let _ = write!(
        text,
        "\nYour signature says: I read the reports, and I accept every finding that stays open.\n\
         This is an internal review by {} AI families. It is not an outside audit.\n\
         Signing key: {}\n",
        record.reviewers.len(),
        record.human_signoff.custodian_did
    );
    text
}

fn run_sign_review(file: &Path, repo: &Path, key: PathBuf, out: &Path) -> anyhow::Result<()> {
    use elastos_server::audit_record::{
        check_audit_record, sign_audit_record, verify_signed_audit_record,
    };
    use std::io::{BufRead as _, IsTerminal as _, Write as _};
    anyhow::ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "Only a person can sign a review. Run this command yourself in a terminal window."
    );
    let payload = read_envelope_file(file)?;
    let draft: serde_json::Value = serde_json::from_slice(&payload)?;
    let signer = draft["human_signoff"]["custodian_did"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let record = check_audit_record(&payload, &signer, repo)
        .map_err(|error| anyhow::anyhow!("Nothing was signed. {error}."))?;
    print!(
        "{}\nType SIGN to sign it. Anything else stops: ",
        review_summary(&record, &elastos_server::audit_record::outside(repo)?)
    );
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().take(64).read_line(&mut answer)?;
    anyhow::ensure!(answer.trim() == "SIGN", "Nothing was signed.");
    let key = crate::trust_cmd::load_signing_key_or_default(Some(key))?;
    anyhow::ensure!(
        elastos_identity::encode_signing_key_did(&key) == signer,
        "Nothing was signed. This key is not the one that the review names."
    );
    let signed = sign_audit_record(&key, &record)?;
    // The same check that everyone else runs, on the bytes that are written.
    verify_signed_audit_record(&signed, &[&signer], repo)
        .map_err(|error| anyhow::anyhow!("Nothing was written. {error}."))?;
    // The file appears complete or not at all, and never replaces another one.
    let folder = match out.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    };
    let write = || -> std::io::Result<()> {
        let mut staged = tempfile::NamedTempFile::new_in(folder)?;
        staged.write_all(&signed)?;
        staged.as_file().sync_all()?;
        staged.persist_noclobber(out)?;
        Ok(())
    };
    write().map_err(|err| anyhow::anyhow!("Cannot create '{}': {err}", out.display()))?;
    println!("Signed. The signed review is in {}.", out.display());
    Ok(())
}

fn run_verify_audit(file: &Path, repo: &Path, custodians: &[String]) -> anyhow::Result<()> {
    let repo_meta = std::fs::metadata(repo).map_err(|err| {
        anyhow::anyhow!(
            "Cannot open repository directory '{}': {err}",
            repo.display()
        )
    })?;
    anyhow::ensure!(
        repo_meta.is_dir(),
        "Repository path '{}' must be a directory",
        repo.display()
    );
    let bytes = read_envelope_file(file)?;
    let pins: Vec<&str> = custodians.iter().map(String::as_str).collect();
    let record = elastos_server::audit_record::verify_signed_audit_record(&bytes, &pins, repo)?;
    let outside = elastos_server::audit_record::outside(repo)?;
    print!(
        "Verified: Custodian-signed internal AI security review\n\
         \x20 Schema:    {}\n\
         \x20 Commit:    {}\n\
         \x20 Custodian: {}\n\
         \x20 Findings:  {} recorded (all closed or accepted follow-ups)\n{}",
        record.schema,
        record.commit,
        record.human_signoff.custodian_did,
        record.findings.len(),
        who_reviewed(&record, &outside),
    );
    Ok(())
}

#[cfg(not(unix))]
async fn run_home_lock_security(_: HomeLockCommand) -> anyhow::Result<()> {
    anyhow::bail!("Home key custody is unavailable on this platform")
}

#[cfg(unix)]
async fn run_home_lock_security(cmd: HomeLockCommand) -> anyhow::Result<()> {
    use elastos_server::api::{gateway, home_lock_gateway::HomeLockStatus};
    let dir = elastos_server::sources::default_data_dir();
    let coords = elastos_server::runtime_control::running_home(&dir)
        .await
        .ok_or_else(|| anyhow::anyhow!("Start Home first. This command needs a running Home."))?;
    if !coords.is_gateway_runtime() {
        // A Home that runs without its pages has no passkey sign-in.
        return run_local_security(&coords, cmd).await;
    }
    let (base, client) = home_client(&coords, std::time::Duration::from_secs(60))?;
    // Before the first passkey there is no owner to approve the command.
    if !matches!(cmd, HomeLockCommand::Status) && !home_has_owner(&client, &base).await {
        return run_local_security(&coords, cmd).await;
    }
    let action = match cmd {
        HomeLockCommand::Status => "lock-status",
        HomeLockCommand::Lock => "lock",
        HomeLockCommand::Unlock => "unlock",
        HomeLockCommand::WrapKeys { .. } => "wrap-keys",
    };
    let (without_recovery_kit, recovery_kit_saved) = match cmd {
        HomeLockCommand::WrapKeys {
            without_recovery_kit,
            recovery_kit_saved,
        } => (without_recovery_kit, recovery_kit_saved),
        _ => (false, false),
    };
    let url = base.join(&format!("/api/auth/home/{action}"))?;
    let request = if matches!(cmd, HomeLockCommand::Status) {
        client
            .get(url.clone())
            .header("origin", url.origin().ascii_serialization())
    } else {
        // Use the same fresh passkey approval as home --cli-launch-token.
        let token = gateway::request_security_grant(base.as_str()).await?;
        let request = client.post(url).header("x-elastos-home-token", token);
        if matches!(cmd, HomeLockCommand::Lock) {
            request
        } else {
            #[derive(serde::Serialize)]
            struct Input<'a> {
                passphrase: &'a str,
                without_recovery_kit: bool,
                recovery_kit_saved: bool,
            }
            let line = read_passphrase(&cmd).await?;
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

/// Where this person's running Home answers, and a client that goes only there.
#[cfg(unix)]
pub(crate) async fn running_home() -> anyhow::Result<(
    elastos_server::local_http::LoopbackHttpBaseUrl,
    reqwest::Client,
)> {
    use elastos_server::runtime_control::{read_attachable_runtime_coords, AttachableRuntimeKind};
    let dir = elastos_server::sources::default_data_dir();
    let coords = read_attachable_runtime_coords(&dir, AttachableRuntimeKind::Gateway)
        .await
        .ok_or_else(|| anyhow::anyhow!("Start Home first. This command needs a running Home."))?;
    home_client(&coords, std::time::Duration::from_secs(30))
}

#[cfg(unix)]
fn home_client(
    coords: &elastos_server::runtime_control::RuntimeCoords,
    timeout: std::time::Duration,
) -> anyhow::Result<(
    elastos_server::local_http::LoopbackHttpBaseUrl,
    reqwest::Client,
)> {
    let page = coords.home_url.strip_suffix("/home/").unwrap_or_default();
    let base = elastos_server::local_http::LoopbackHttpBaseUrl::parse(page)?;
    let client = elastos_server::tls_provider::reqwest_loopback_client_builder()
        .timeout(timeout)
        .build()?;
    Ok((base, client))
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
    cmd: HomeLockCommand,
) -> anyhow::Result<()> {
    let (action, body) = match cmd {
        HomeLockCommand::Status => ("status", Vec::new()),
        HomeLockCommand::Lock => ("lock", Vec::new()),
        HomeLockCommand::Unlock => ("unlock", exact_passphrase(&cmd).await?),
        HomeLockCommand::WrapKeys { .. } => ("wrap-keys", exact_passphrase(&cmd).await?),
    };
    let tokens = elastos_server::runtime_control::attach_to_runtime(coords).await?;
    let base = elastos_server::local_http::LoopbackHttpBaseUrl::parse(&coords.api_url)?;
    let response = elastos_server::tls_provider::reqwest_loopback_client_builder()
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
    // So does a lock that waits for an app or the wallet to stop.
    for why in ["wallet_closed", "lock_unfinished"] {
        if let Some(reason) = home.get(why) {
            shown[why] = reason.clone();
        }
    }
    println!("{shown}");
    Ok(())
}

#[cfg(unix)]
async fn exact_passphrase(cmd: &HomeLockCommand) -> anyhow::Result<Vec<u8>> {
    let line = read_passphrase(cmd).await?;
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
        let cmd = match mode.as_str() {
            "terminate" => HomeLockCommand::WrapKeys {
                without_recovery_kit: false,
                recovery_kit_saved: false,
            },
            _ => HomeLockCommand::Unlock,
        };
        let result = read_passphrase(&cmd).await;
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
    let refused = format!("Home unlock failed. {LOST_PASSPHRASE}");
    assert!(elastos_server::api::home_lock_gateway::is_displayable_home_lock_error(&refused));
    assert_ne!(initial.0 & libc::ECHO, 0);
    // A home folder of its own: other tests here change the one of this process.
    let own = tempfile::tempdir().unwrap();
    let folder = own.path().join(if cfg!(target_os = "macos") {
        "Library/Application Support/elastos"
    } else {
        ".local/share/elastos"
    });
    for mode in ["interrupt", "terminate", "complete"] {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "security_cmd::partial_terminal_passphrase_remains_interruptible",
                "--nocapture",
            ])
            .env("HOME_PASSPHRASE_PTY_CHILD", mode)
            .env("HOME", own.path())
            .env_remove("XDG_DATA_HOME")
            .stdin(slave.try_clone().unwrap())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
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
        let output = child.wait_with_output().unwrap();
        let shown = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{shown}");
        assert_eq!(settings(), initial);
        // Only the unlock question names the way back, before it asks.
        assert!(shown.contains("Home passphrase: "), "{shown}");
        assert_eq!(
            shown.contains(&format!("{LOST_PASSPHRASE}\nHome passphrase: ")),
            mode != "terminate",
            "{shown}"
        );
        // The way back renames the data folder, so the terminal says where it is.
        assert_eq!(
            shown.contains(&format!(
                "This Home's data folder: {}\n{LOST_PASSPHRASE}\n",
                folder.display()
            )),
            mode != "terminate",
            "{shown}"
        );
    }
}

/// The unlock question on the page and a refused unlock say the same.
#[cfg(unix)]
const LOST_PASSPHRASE: &str = "If the passphrase is lost, Home cannot reset it. Stop Home and give its data folder (usually ~/Library/Application Support/elastos on a Mac, ~/.local/share/elastos on Linux) and the program ~/.local/bin/elastos other names. Then run the install command again and choose “I already have a Home” with your Recovery Kit.";

#[cfg(unix)]
async fn read_passphrase(cmd: &HomeLockCommand) -> anyhow::Result<zeroize::Zeroizing<String>> {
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
    let usable = |line: &str| {
        let phrase = elastos_server::HomePassphrase::from_stdin_line(line).ok();
        phrase
            .filter(|_| line.len() < LIMIT)
            .ok_or_else(|| anyhow::anyhow!("Use 12 to 128 characters"))
    };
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
        let mut ask = async |question: &str| -> anyhow::Result<zeroize::Zeroizing<String>> {
            eprint!("{question}");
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
            let mut line = zeroize::Zeroizing::new(String::with_capacity(LIMIT));
            line.push_str(std::str::from_utf8(&bytes[..used])?);
            Ok(line)
        };
        if matches!(cmd, HomeLockCommand::Unlock) {
            let folder = elastos_server::sources::default_data_dir();
            eprintln!("This Home's data folder: {}", folder.display());
            eprintln!("{LOST_PASSPHRASE}");
        }
        line = ask("Home passphrase: ").await?;
        // Nobody sees what they type, and Home cannot reset it. So a new one is
        // typed twice, as on the page.
        if matches!(cmd, HomeLockCommand::WrapKeys { .. }) {
            let new = usable(&line)?;
            eprintln!();
            let again = ask("Type it again: ").await?;
            anyhow::ensure!(
                usable(&again).is_ok_and(|again| again.as_str() == new.as_str()),
                "The two passphrases differ, so Home keeps its keys as they are. Run this command again."
            );
        }
    } else {
        stdin.lock().take(LIMIT as u64).read_line(&mut line)?;
    }
    usable(&line)?;
    Ok(line)
}

/// What a rotation ends, and what it does not. Sign-ins have a record of their own.
const ROTATED_NEXT: &str = "Restart Home now. The new key counts from then on, and all earlier permissions end. Everybody who is signed in stays signed in.";

pub async fn run_emergency(cmd: EmergencyCommand, data_dir: &Path) -> anyhow::Result<()> {
    match cmd {
        EmergencyCommand::Rotate {
            reason,
            without_record,
        } => {
            use anyhow::Context;
            // Refuse before load_or_generate can create an initial key.
            anyhow::ensure!(
                cfg!(all(unix, not(elastos_unsupported_os_check))),
                "This platform cannot safely rotate the capability signing key."
            );
            use elastos_server::home_audit::{record_key_rotation, KeyRotation, REASON_LIMIT};
            anyhow::ensure!(
                reason.len() <= REASON_LIMIT,
                "Give a shorter reason: at most {REASON_LIMIT} bytes."
            );
            // A linked data folder is the folder it names.
            let data_dir = &data_dir
                .canonicalize()
                .and_then(|dir| std::fs::read_dir(&dir).map(|_| dir))
                .context("Home could not open its data directory.")?;
            const FAILED: &str = "Key rotation failed. Check the Home data directory and capability store before retrying.";
            // The Runtimes that run this Home's apps have keys of their own.
            let mut keys = vec![("Home", data_dir.clone())];
            for (name, dir) in elastos_server::runtime_control::managed_runtime_data_dirs(data_dir)
            {
                match dir.join("signing_key").symlink_metadata() {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                    found => {
                        found.context(FAILED)?;
                        keys.push((name, dir));
                    }
                }
            }
            // This only reads. Until every key and every store is known to be in
            // order, nothing on the disk changes.
            use elastos_server::api::handlers::settle;
            for (_, dir) in &keys {
                capability::CapabilityManager::check_rotation(dir).context(FAILED)?;
                settle::check_pending_list(dir).context(FAILED)?;
            }
            // Each key is rotated in the store that the next start opens.
            let rotate = async |dir: &Path| -> anyhow::Result<[u8; 32]> {
                let mut manager = capability::CapabilityManager::load_or_generate(
                    dir,
                    Arc::new(settle::open_capability_store(dir).await?),
                    Arc::new(primitives::audit::AuditLog::new()),
                    Arc::new(primitives::metrics::MetricsManager::new()),
                )?;
                Ok(manager.rotate_signing_key(dir, &reason)?)
            };
            // A rotated key ends earlier permissions, so one failure stops no other rotation.
            let mut done = KeyRotation {
                reason: &reason,
                new_public_key: None,
                rotated: Vec::new(),
                not_rotated: Vec::new(),
            };
            // No key changes before the record says so, unless the owner decides it.
            let announced = record_key_rotation(data_dir, &done, true);
            let unrecorded = announced.is_err();
            if !without_record {
                announced.context(
                    "The key rotation did not start, because Home could not add it to its audit record. Run elastos security verify-audit: it names what to repair. If you need new keys before that, add --without-record. The record will then not show this rotation.",
                )?;
            }
            let mut failure = None;
            for (name, dir) in keys {
                match rotate(&dir).await {
                    Ok(public) => {
                        done.rotated.push(name);
                        if name == "Home" {
                            done.new_public_key = Some(hex::encode(public));
                        }
                    }
                    Err(error) => {
                        done.not_rotated.push(name);
                        failure = Some(error);
                    }
                }
            }
            let recorded = if unrecorded {
                Ok(false)
            } else {
                record_key_rotation(data_dir, &done, false)
            };
            if done.rotated.is_empty() {
                return Err(failure.expect("one key is always tried")).context(FAILED);
            }
            if let Some(error) = failure {
                let record = match recorded {
                    _ if unrecorded => "Home's audit record does not show this rotation.",
                    Ok(true) => "This is in Home's audit record.",
                    Ok(false) => "This Home has no audit record yet.",
                    Err(_) => "Home could not add this to its audit record.",
                };
                return Err(error).with_context(|| {
                    format!(
                        "Key rotation is not complete. Rotated: {}. Not rotated: {}. {record} Check the folder of each key that is not rotated, then run this command again.",
                        done.rotated.join(", "),
                        done.not_rotated.join(", ")
                    )
                });
            }
            println!("Signing key rotated.");
            println!(
                "  New public key: {}",
                done.new_public_key.as_deref().unwrap_or("-")
            );
            println!(
                "  Keys of the Runtimes that run apps, also rotated: {}",
                done.rotated.len() - 1
            );
            println!("  Reason: {}", reason);
            let recorded = recorded.context(
                "The key was rotated, but Home could not add the outcome to its audit record. The record shows the start of this rotation. Run elastos security verify-audit.",
            )?;
            if recorded {
                println!("  Added to this Home's audit record.");
            }
            if unrecorded {
                println!("  Home's audit record does not show this rotation, because it could not be written.");
            }
            println!();
            println!("{ROTATED_NEXT}");
        }
    }

    Ok(())
}

#[tokio::test]
async fn emergency_refuses_before_creating_a_key() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("Home");
    let expected = if cfg!(all(unix, not(elastos_unsupported_os_check))) {
        std::fs::write(&data, b"existing file").unwrap();
        "Home could not open its data directory."
    } else {
        "This platform cannot safely rotate the capability signing key."
    };
    let error = run_emergency(
        EmergencyCommand::Rotate {
            reason: "test".into(),
            without_record: false,
        },
        &data,
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), expected);
    if cfg!(all(unix, not(elastos_unsupported_os_check))) {
        assert_eq!(std::fs::read(&data).unwrap(), b"existing file");
    } else {
        assert!(!data.join("signing_key").try_exists().unwrap());
        assert!(!data.try_exists().unwrap());
    }
}
