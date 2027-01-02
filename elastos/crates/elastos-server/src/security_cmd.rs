use clap::Subcommand;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use elastos_runtime::{capability, primitives};

#[derive(Subcommand)]
pub enum TlsCommand {
    #[command(about = say!("cli.show_where_the_certificate_of_elastos_serve"))]
    Trust,
    #[command(about = say!("cli.regenerate_leaf_certificate_e_g_after_ip"))]
    Regen,
}

#[derive(Subcommand)]
pub enum EmergencyCommand {
    #[command(about = say!("cli.give_home_a_new_signing_key_after_a_restart"))]
    Rotate {
        #[arg(help = say!("cli.reason_for_the_emergency_rotation"))]
        #[arg(long, default_value = "key compromise")]
        reason: String,
        #[arg(help = say!("cli.rotate_even_when_home_cannot_add_this_to_its"))]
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
    #[command(about = say!("cli.show_the_running_homes_key_status"))]
    Status,
    #[command(about = say!("cli.unlock_home_with_a_passphrase"))]
    Unlock {
        #[arg(help = say!("cli.let_the_key_store_of_the_computer_that_runs"))]
        #[arg(long)]
        key_store: bool,
    },
    #[command(about = say!("cli.lock_home"))]
    Lock,
    #[command(about = say!("cli.give_an_open_home_another_passphrase"))]
    ChangePassphrase {
        #[arg(help = say!("cli.you_no_longer_know_the_present_passphrase"))]
        #[arg(long)]
        forgotten: bool,
    },
    #[command(about = say!("cli.let_the_key_store_of_the_computer_that_runs_2"), long_about = say!("cli.let_the_key_store_of_the_computer_that_runs_3"))]
    KeyStore {
        #[command(subcommand)]
        change: KeyStoreCommand,
    },
    #[command(about = say!("cli.take_this_homes_entry_out_of_the_key_store"), long_about = say!("cli.take_this_homes_entry_out_of_the_key_store_2"))]
    #[command(hide = true)]
    ForgetKeyStore,
    #[command(about = say!("cli.set_the_home_passphrase_and_wrap_this_homes"))]
    WrapKeys {
        #[arg(help = say!("cli.go_on_without_a_saved_recovery_kit_if_you"))]
        #[arg(long)]
        without_recovery_kit: bool,
        #[arg(help = say!("cli.you_have_the_file_of_the_recovery_kit_that"))]
        #[arg(long, conflicts_with = "without_recovery_kit")]
        recovery_kit_saved: bool,
    },
    #[command(about = say!("cli.check_this_homes_signed_audit_record_or_a"), long_about = say!("cli.check_this_homes_signed_audit_record_or_a_2"))]
    VerifyAudit {
        #[arg(help = say!("cli.signed_review_record_to_check_against_a"))]
        #[arg(requires = "custodians")]
        file: Option<PathBuf>,
        #[arg(help = say!("cli.source_folder_that_the_review_covers"))]
        #[arg(long, value_name = "DIR", default_value = ".", requires = "file")]
        repo: PathBuf,
        #[arg(help = say!("cli.public_key_of_the_person_who_signs_reviews"))]
        #[arg(long = "custodian", value_name = "KEY", requires = "file")]
        custodians: Vec<String>,
    },
    #[command(about = say!("cli.read_a_finished_security_review_and_sign_it"), long_about = say!("cli.read_a_finished_security_review_and_sign_it_2"))]
    SignReview {
        #[arg(help = say!("cli.review_record_to_sign"))]
        record: PathBuf,
        #[arg(help = say!("cli.source_folder_that_the_review_covers"))]
        #[arg(long, value_name = "DIR", default_value = ".")]
        repo: PathBuf,
        #[arg(help = say!("cli.file_with_your_signing_key"))]
        #[arg(long, value_name = "FILE")]
        key: PathBuf,
        #[arg(help = say!("cli.signed_review_file_to_write"))]
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
    },
}

#[derive(Clone, Copy, Subcommand)]
pub enum KeyStoreCommand {
    #[command(about = say!("cli.show_whether_it_opens_this_home_and_why_it"))]
    Status,
    #[command(about = say!("cli.turn_it_on_asks_for_the_passphrase"))]
    On,
    #[command(about = say!("cli.turn_it_off_so_that_only_the_passphrase_opens"))]
    Off,
}

enum HomeLockCommand {
    Status,
    Unlock,
    UnlockByKeyStore,
    ChangePassphrase {
        forgotten: bool,
    },
    KeyStore(KeyStoreCommand),
    Lock,
    WrapKeys {
        without_recovery_kit: bool,
        recovery_kit_saved: bool,
    },
}

pub async fn run_security(cmd: SecurityCommand, data_dir: &Path) -> anyhow::Result<()> {
    match cmd {
        SecurityCommand::Status => run_home_lock_security(HomeLockCommand::Status).await,
        SecurityCommand::Unlock { key_store: false } => {
            run_home_lock_security(HomeLockCommand::Unlock).await
        }
        SecurityCommand::Unlock { key_store: true } => {
            run_home_lock_security(HomeLockCommand::UnlockByKeyStore).await
        }
        SecurityCommand::ChangePassphrase { forgotten } => {
            run_home_lock_security(HomeLockCommand::ChangePassphrase { forgotten }).await
        }
        SecurityCommand::ForgetKeyStore => forget_key_store(data_dir.to_owned()).await,
        SecurityCommand::KeyStore { change } => {
            run_home_lock_security(HomeLockCommand::KeyStore(change)).await
        }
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

/// Of the Home that the caller names: whoever removes one names its folder.
#[cfg(unix)]
async fn forget_key_store(dir: std::path::PathBuf) -> anyhow::Result<()> {
    anyhow::ensure!(
        elastos_server::runtime_control::running_home(&dir)
            .await
            .is_none(),
        say!("cli.home_is_running_use_elastos_security_key")
    );
    tokio::task::spawn_blocking(move || elastos_server::forget_key_store(&dir)).await?
}

#[cfg(not(unix))]
async fn forget_key_store(_dir: std::path::PathBuf) -> anyhow::Result<()> {
    anyhow::bail!(say!("cli.home_key_custody_is_unavailable_on_this"))
}

fn run_verify_home_audit() -> anyhow::Result<()> {
    let dir = elastos_server::sources::default_data_dir();
    let record = elastos_server::home_audit::check_home_audit(&dir)
        .map_err(|error| anyhow::anyhow!(elastos_server::home_audit::not_intact(&error)))?;
    tell!(
        "cli.this_homes_audit_record_is_intact_no_kept",
        record = record.first,
        record_2 = record.last,
        owners = match record.owners {
            Some((count, first, last)) => format!(
                say!("cli.count_from_before_first_to_last"),
                count = count,
                first = first,
                last = last
            ),
            None => told!("cli.none_from_before").to_string(),
        } + &record.owners_lost_at.map_or_else(String::new, |at| {
            format!(
                say!("cli.on_at_home_noted_that_the_list_was_missing_or"),
                at = at
            )
        }),
        last_type = record.last_type,
        last_at = record.last_at,
        check_value = record.check_value,
        signer = record
            .signer
            .strip_prefix("did:key:")
            .unwrap_or(&record.signer)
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
    let file = options.open(path).map_err(|err| {
        anyhow::anyhow!(
            say!("cli.cannot_open_audit_envelope_path_err"),
            path = path.display(),
            err = err
        )
    })?;
    let meta = file.metadata().map_err(|err| {
        anyhow::anyhow!(
            say!("cli.cannot_inspect_audit_envelope_path_err"),
            path = path.display(),
            err = err
        )
    })?;
    anyhow::ensure!(
        meta.is_file(),
        say!("cli.audit_envelope_path_must_be_a_regular_file"),
        path = path.display()
    );
    let max_bytes = elastos_server::signature_envelope::MAX_REVIEW_BYTES;
    let fits = |bytes: u64| {
        let large = say!("cli.audit_envelope_exceeds");
        anyhow::ensure!(bytes <= max_bytes as u64, "{large} {max_bytes} bytes");
        Ok(())
    };
    // A file that is too large is not read. One that grows meanwhile ends one byte later.
    fits(meta.len())?;
    let mut bytes = Vec::new();
    (&file)
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| {
            anyhow::anyhow!(
                say!("cli.cannot_read_audit_envelope_path_err"),
                path = path.display(),
                err = err
            )
        })?;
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
        say!("cli.not_covered_not_covered"),
        not_covered = elastos_server::audit_record::NOT_COVERED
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
        say!("cli.only_a_person_can_sign_a_review_run_this")
    );
    let payload = read_envelope_file(file)?;
    let draft: serde_json::Value = serde_json::from_slice(&payload)?;
    let signer = draft["human_signoff"]["custodian_did"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let record = check_audit_record(&payload, &signer, repo)
        .map_err(|error| anyhow::anyhow!(say!("cli.nothing_was_signed_error"), error = error))?;
    print!(
        "{}",
        said!(
            "cli.repo_type_sign_to_sign_it_anything_else_stops",
            repo = review_summary(&record, &elastos_server::audit_record::outside(repo)?)
        )
    );
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().take(64).read_line(&mut answer)?;
    anyhow::ensure!(answer.trim() == "SIGN", say!("cli.nothing_was_signed"));
    let key = crate::trust_cmd::load_signing_key_or_default(Some(key))?;
    anyhow::ensure!(
        elastos_identity::encode_signing_key_did(&key) == signer,
        say!("cli.nothing_was_signed_this_key_is_not_the_one")
    );
    let signed = sign_audit_record(&key, &record)?;
    // The same check that everyone else runs, on the bytes that are written.
    verify_signed_audit_record(&signed, &[&signer], repo)
        .map_err(|error| anyhow::anyhow!(say!("cli.nothing_was_written_error"), error = error))?;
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
    write().map_err(|err| {
        anyhow::anyhow!(
            say!("cli.cannot_create_out_err"),
            out = out.display(),
            err = err
        )
    })?;
    tell!(
        "cli.signed_the_signed_review_is_in_out",
        out = out.display()
    );
    Ok(())
}

fn run_verify_audit(file: &Path, repo: &Path, custodians: &[String]) -> anyhow::Result<()> {
    let repo_meta = std::fs::metadata(repo).map_err(|err| {
        anyhow::anyhow!(
            say!("cli.cannot_open_repository_directory_repo_err"),
            repo = repo.display(),
            err = err
        )
    })?;
    anyhow::ensure!(
        repo_meta.is_dir(),
        say!("cli.repository_path_repo_must_be_a_directory"),
        repo = repo.display()
    );
    let bytes = read_envelope_file(file)?;
    let pins: Vec<&str> = custodians.iter().map(String::as_str).collect();
    let record = elastos_server::audit_record::verify_signed_audit_record(&bytes, &pins, repo)?;
    let outside = elastos_server::audit_record::outside(repo)?;
    print!(
        "{}",
        said!(
            "cli.verified_custodian_signed_internal_ai",
            schema = record.schema,
            commit = record.commit,
            custodian_did = record.human_signoff.custodian_did,
            findings = record.findings.len(),
            outside = who_reviewed(&record, &outside)
        )
    );
    Ok(())
}

#[cfg(not(unix))]
async fn run_home_lock_security(_: HomeLockCommand) -> anyhow::Result<()> {
    anyhow::bail!(say!("cli.home_key_custody_is_unavailable_on_this"))
}

#[cfg(unix)]
async fn run_home_lock_security(cmd: HomeLockCommand) -> anyhow::Result<()> {
    use elastos_server::api::{
        gateway::{self, KeyCommand},
        home_key_store_gateway::KeyStoreStatus,
        home_lock_gateway::HomeLockStatus,
    };
    let dir = elastos_server::sources::default_data_dir();
    let coords = elastos_server::runtime_control::running_home(&dir)
        .await
        .ok_or_else(|| {
            anyhow::anyhow!(say!("cli.start_home_first_this_command_needs_a_running"))
        })?;
    if !coords.is_gateway_runtime() {
        // A Home that runs without its pages has no passkey sign-in.
        return run_local_security(&coords, cmd).await;
    }
    let (base, client) = home_client(&coords, std::time::Duration::from_secs(60))?;
    // Before the first passkey there is no owner to approve the command.
    if !matches!(cmd, HomeLockCommand::Status) && !home_has_owner(&client, &base).await {
        return run_local_security(&coords, cmd).await;
    }
    // What the owner reads and approves, and the door that this opens.
    let (action, command) = match cmd {
        HomeLockCommand::Status => ("home/lock-status", None),
        HomeLockCommand::Lock => ("home/lock", Some(KeyCommand::Lock)),
        HomeLockCommand::Unlock => ("home/unlock", Some(KeyCommand::Unlock)),
        HomeLockCommand::UnlockByKeyStore => {
            ("home/key-store/unlock", Some(KeyCommand::UnlockByKeyStore))
        }
        HomeLockCommand::ChangePassphrase { forgotten: false } => {
            ("home/change-passphrase", Some(KeyCommand::ChangePassphrase))
        }
        HomeLockCommand::ChangePassphrase { forgotten: true } => (
            "home/change-passphrase",
            Some(KeyCommand::ReplacePassphrase),
        ),
        HomeLockCommand::KeyStore(KeyStoreCommand::Status) => {
            ("home/key-store", Some(KeyCommand::KeyStoreStatus))
        }
        HomeLockCommand::KeyStore(KeyStoreCommand::On) => {
            ("home/key-store/turn-on", Some(KeyCommand::KeyStoreOn))
        }
        HomeLockCommand::KeyStore(KeyStoreCommand::Off) => {
            ("home/key-store/turn-off", Some(KeyCommand::KeyStoreOff))
        }
        HomeLockCommand::WrapKeys {
            without_recovery_kit,
            recovery_kit_saved,
        } => (
            "home/wrap-keys",
            Some(KeyCommand::WrapKeys {
                without_recovery_kit,
                recovery_kit_saved,
            }),
        ),
    };
    let (without_recovery_kit, recovery_kit_saved) = match cmd {
        HomeLockCommand::WrapKeys {
            without_recovery_kit,
            recovery_kit_saved,
        } => (without_recovery_kit, recovery_kit_saved),
        _ => (false, false),
    };
    let url = base.join(&format!("/api/auth/{action}"))?;
    let request = if let Some(command) = command {
        // The owner approves this one command with a fresh passkey.
        let token = gateway::request_security_grant(base.as_str(), command).await?;
        let request = client.post(url).header("x-elastos-home-token", token);
        if matches!(
            cmd,
            HomeLockCommand::Lock
                | HomeLockCommand::UnlockByKeyStore
                | HomeLockCommand::KeyStore(KeyStoreCommand::Status)
        ) {
            request
        } else if let HomeLockCommand::ChangePassphrase { forgotten } = cmd {
            let present = match forgotten {
                false => Some(ask_passphrase(say!("cli.present_passphrase")).await?),
                true => None,
            };
            let new = ask_passphrase(say!("cli.new_passphrase")).await?;
            if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                let again = ask_passphrase(say!("cli.new_passphrase_again")).await?;
                anyhow::ensure!(
                    new.as_str() == again.as_str(),
                    say!("cli.the_two_new_passphrases_differ")
                );
            }
            #[derive(serde::Serialize)]
            struct Change<'a> {
                #[serde(skip_serializing_if = "Option::is_none")]
                passphrase: Option<&'a str>,
                forgotten: bool,
                new_passphrase: &'a str,
            }
            request.json(&Change {
                passphrase: present.as_ref().map(|present| present.as_str()),
                forgotten,
                new_passphrase: new.as_str(),
            })
        } else if matches!(cmd, HomeLockCommand::KeyStore(_)) {
            let phrase = ask_passphrase(say!("cli.home_passphrase_2")).await?;
            #[derive(serde::Serialize)]
            struct Typed<'a> {
                passphrase: &'a str,
            }
            request.json(&Typed {
                passphrase: phrase.as_str(),
            })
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
    } else {
        client
            .get(url.clone())
            .header("origin", url.origin().ascii_serialization())
    };
    let response = request.send().await?;
    if !response.status().is_success() {
        let command = action.rsplit('/').next().unwrap_or(action);
        return Err(security_refusal(command, response).await);
    }
    let status = if matches!(cmd, HomeLockCommand::KeyStore(_)) {
        serde_json::to_string(&response.json::<KeyStoreStatus>().await?)?
    } else {
        let mut answer = response.json::<serde_json::Value>().await?;
        // The passphrase is changed, and something about it has to be read.
        if let Some(note) = answer.as_object_mut().and_then(|it| it.remove("note")) {
            eprintln!("{}", note.as_str().unwrap_or_default());
        }
        serde_json::to_string(&serde_json::from_value::<HomeLockStatus>(answer)?)?
    };
    println!("{status}");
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
        .ok_or_else(|| {
            anyhow::anyhow!(say!("cli.start_home_first_this_command_needs_a_running"))
        })?;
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
        HomeLockCommand::UnlockByKeyStore
        | HomeLockCommand::ChangePassphrase { .. }
        | HomeLockCommand::KeyStore(_) => {
            anyhow::bail!(say!("cli.this_needs_an_owner_who_approves_it_with_a"))
        }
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
    let reason = reason.unwrap_or(say!("cli.check_security_status_and_the_approval_in"));
    anyhow::anyhow!(
        say!("cli.home_declined_action_status_reason"),
        action = action,
        status = status,
        reason = reason
    )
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
const LOST_PASSPHRASE: &str = say!("cli.if_the_passphrase_is_lost_home_cannot_reset_2");

#[cfg(unix)]
async fn ask_passphrase(name: &str) -> anyhow::Result<elastos_server::HomePassphrase> {
    let line = read_hidden(name, None).await?;
    elastos_server::HomePassphrase::from_stdin_line(&line)
}

/// For another command that needs a passphrase. The terminal does not show it.
pub(crate) async fn passphrase_from_the_terminal() -> anyhow::Result<zeroize::Zeroizing<String>> {
    #[cfg(unix)]
    {
        read_passphrase(&HomeLockCommand::Status).await
    }
    #[cfg(not(unix))]
    {
        anyhow::bail!(say!("cli.this_computer_cannot_read_a_passphrase_here"))
    }
}

#[cfg(unix)]
async fn read_passphrase(cmd: &HomeLockCommand) -> anyhow::Result<zeroize::Zeroizing<String>> {
    read_hidden(say!("cli.home_passphrase_2"), Some(cmd)).await
}

/// This program is a command of a person: when it needs a signing key and no
/// open Home helps, it may ask for the passphrase here. Home itself never does.
pub(crate) fn ask_for_signing_keys_here() {
    #[cfg(unix)]
    elastos_server::ask_in_this_terminal(|why, which| {
        anyhow::ensure!(
            std::io::IsTerminal::is_terminal(&std::io::stdin()),
            say!("cli.your_home_is_locked_or_does_not_run_and_its")
        );
        eprintln!("{}", elastos_server::words::again(why));
        let which = elastos_server::words::again(which);
        let ask = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(read_hidden(&which, None))
        };
        // Commands get here with and without a Tokio loop of their own.
        let line = std::thread::scope(|scope| scope.spawn(ask).join())
            .map_err(|_| anyhow::anyhow!(say!("cli.home_passphrase_entry_failed")))??;
        elastos_server::HomePassphrase::from_stdin_line(&line)
    });
}

#[cfg(unix)]
async fn read_hidden(
    name: &str,
    cmd: Option<&HomeLockCommand>,
) -> anyhow::Result<zeroize::Zeroizing<String>> {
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
    // At most 128 letters, CRLF, and one byte to detect overflow. A keyboard that
    // types every mark on its own needs up to 12 bytes for a letter.
    const LIMIT: usize = 128 * 12 + 3;
    let usable = |line: &str| {
        let phrase = elastos_server::HomePassphrase::from_stdin_line(line).ok();
        phrase
            .filter(|_| line.len() < LIMIT)
            .ok_or_else(|| anyhow::anyhow!(say!("cli.use_12_to_128_characters")))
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
                    _ = interrupt.recv() => anyhow::bail!(say!("cli.home_passphrase_entry_cancelled")),
                    _ = terminate.recv() => anyhow::bail!(say!("cli.home_passphrase_entry_cancelled")),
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
        if matches!(cmd, Some(HomeLockCommand::Unlock)) {
            let folder = elastos_server::sources::default_data_dir();
            tell_error!(
                "cli.this_homes_data_folder_folder",
                folder = folder.display()
            );
            eprintln!("{LOST_PASSPHRASE}");
        }
        line = ask(&format!("{name}: ")).await?;
        // Nobody sees what they type, and Home cannot reset it. So a new one is
        // typed twice, as on the page.
        if matches!(cmd, Some(HomeLockCommand::WrapKeys { .. })) {
            let new = usable(&line)?;
            eprintln!();
            let again = ask(say!("cli.type_it_again")).await?;
            anyhow::ensure!(
                usable(&again).is_ok_and(|again| again.as_str() == new.as_str()),
                say!("cli.the_two_passphrases_differ_so_home_keeps_its")
            );
        }
    } else {
        stdin.lock().take(LIMIT as u64).read_line(&mut line)?;
    }
    usable(&line)?;
    Ok(line)
}

/// What a rotation ends, and what it does not. Sign-ins have a record of their own.
const ROTATED_NEXT: &str = say!("cli.restart_home_now_the_new_key_counts_from_then");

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
                say!("cli.this_platform_cannot_safely_rotate_the")
            );
            use elastos_server::home_audit::{record_key_rotation, KeyRotation, REASON_LIMIT};
            anyhow::ensure!(
                reason.len() <= REASON_LIMIT,
                say!("cli.give_a_shorter_reason_at_most_reason_limit"),
                REASON_LIMIT = REASON_LIMIT
            );
            // A linked data folder is the folder it names.
            let data_dir = &data_dir
                .canonicalize()
                .and_then(|dir| std::fs::read_dir(&dir).map(|_| dir))
                .context(say!("cli.home_could_not_open_its_data_directory"))?;
            const FAILED: &str = say!("cli.key_rotation_failed_check_the_home_data");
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
                announced.context(say!("cli.the_key_rotation_did_not_start_because_home"))?;
            }
            // Earlier permissions end with their key, and with them what a person
            // answered an app for longer than one run.
            elastos_server::app_answers::forget_all(data_dir).context(FAILED)?;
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
                    _ if unrecorded => say!("cli.homes_audit_record_does_not_show_this"),
                    Ok(true) => say!("cli.this_is_in_homes_audit_record"),
                    Ok(false) => say!("cli.this_home_has_no_audit_record_yet"),
                    Err(_) => say!("cli.home_could_not_add_this_to_its_audit_record"),
                };
                return Err(error).with_context(|| {
                    format!(
                        say!("cli.key_rotation_is_not_complete_rotated_rotated"),
                        rotated = done.rotated.join(", "),
                        not_rotated = done.not_rotated.join(", "),
                        record = record
                    )
                });
            }
            tell!("cli.signing_key_rotated");
            tell!(
                "cli.new_public_key_new_public_key",
                new_public_key = done.new_public_key.as_deref().unwrap_or("-")
            );
            tell!(
                "cli.keys_of_the_runtimes_that_run_apps_also",
                rotated = done.rotated.len() - 1
            );
            tell!("cli.reason_reason_3", reason = reason);
            let recorded =
                recorded.context(say!("cli.the_key_was_rotated_but_home_could_not_add"))?;
            if recorded {
                tell!("cli.added_to_this_homes_audit_record");
            }
            if unrecorded {
                tell!("cli.homes_audit_record_does_not_show_this_2");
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
