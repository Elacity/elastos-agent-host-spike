use std::io::{self, IsTerminal, Write};
use std::path::Path;

use anyhow::Context;

use elastos_server::sources::default_data_dir;

#[derive(Debug, Clone, Default)]
pub(crate) struct IdentityProfile {
    pub(crate) did: Option<String>,
    pub(crate) nickname: Option<String>,
}

pub async fn run_identity(cmd: crate::IdentityCommand) -> anyhow::Result<()> {
    match cmd {
        crate::IdentityCommand::ArmOwner {
            origin,
            rp_id,
            expires_in,
        } => {
            if elastos_server::api::auth_gateway::owner_setup_completed(&default_data_dir())? {
                anyhow::bail!(say!("cli.this_home_already_has_an_owner_sign_in_with"));
            }
            if !io::stdout().is_terminal() {
                anyhow::bail!("owner enrollment requires a local operator terminal");
            }
            let secret = elastos_server::auth::arm_owner_enrollment(
                &default_data_dir(),
                &origin,
                &rp_id,
                expires_in,
            )?;
            tell!(
                "cli.enter_this_one_use_token_in_homes_owner_setup",
                expires_in = expires_in
            );
            println!("{}", secret.as_str());
        }
        crate::IdentityCommand::ArmOwnerRecovery {
            origin,
            rp_id,
            expires_in,
        } => {
            if !io::stdout().is_terminal() {
                anyhow::bail!("owner recovery requires a local operator terminal");
            }
            let code = elastos_server::auth::arm_owner_recovery(
                &default_data_dir(),
                &origin,
                &rp_id,
                expires_in,
            )?;
            tell!(
                "cli.on_the_home_sign_in_screen_choose_recover_and",
                expires_in = expires_in
            );
            println!("{}", code.as_str());
        }
        crate::IdentityCommand::Show => {
            let profile = load_identity_profile(&default_data_dir()).await?;
            print_identity_profile(&profile)?;
        }
        crate::IdentityCommand::Nickname(cmd) => match cmd {
            crate::IdentityNicknameCommand::Get => {
                let profile = load_identity_profile(&default_data_dir()).await?;
                if let Some(nick) = profile.nickname {
                    println!("{}", nick);
                }
            }
            crate::IdentityNicknameCommand::Set { value } => {
                let nick = set_local_nickname(&default_data_dir(), value).await?;
                tell!("cli.nickname_set_to_nick", nick = nick);
            }
        },
    }
    Ok(())
}

/// The one place a nickname storage failure is worded for people. The reason
/// names the nickname file, and the prefix appears exactly once so every caller
/// (Identity, Chat, Home) shows the same sentence.
pub(crate) fn unreadable_nickname_reason(data_dir: &Path) -> String {
    format!(
        "nickname unreadable: {}",
        data_dir.join("did").join("nickname.enc").display()
    )
}

pub(crate) async fn load_identity_profile(data_dir: &Path) -> anyhow::Result<IdentityProfile> {
    let did = elastos_identity::runtime_did(data_dir)
        .ok()
        .filter(|did| !did.trim().is_empty());
    // A storage error is not absence: report it instead of showing "not set".
    let nickname = elastos_identity::load_nickname(data_dir)
        .with_context(|| unreadable_nickname_reason(data_dir))?;
    Ok(IdentityProfile { did, nickname })
}

pub(crate) async fn set_local_nickname(
    data_dir: &Path,
    value: Option<String>,
) -> anyhow::Result<String> {
    // Setting a nickname on an unreadable store is refused with the reason: an
    // empty profile here would overwrite a file the user cannot read.
    let current = load_identity_profile(data_dir).await?;
    let value = resolve_nickname_input(value, current.nickname.as_deref())?;
    let value = elastos_identity::validate_nickname(&value)?;
    elastos_identity::save_nickname(data_dir, &value)?;
    Ok(value)
}

fn profile_id_line(did: &str, terminal: bool) -> String {
    if terminal {
        said!("cli.did_did_2", did = did)
    } else {
        // Deployment tools parse this field from piped output.
        const FIELD: &str = "DID";
        format!("{FIELD}:       {did}")
    }
}

fn print_identity_profile(profile: &IdentityProfile) -> anyhow::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(
        out,
        say!("cli.profile_did"),
        did = if profile.did.is_some() {
            "initialized"
        } else {
            "not initialized yet"
        }
    )?;
    let did = profile.did.as_deref().unwrap_or("(not initialized yet)");
    let line = profile_id_line(did, out.is_terminal());
    writeln!(out, "{line}")?;
    writeln!(
        out,
        say!("cli.nickname_nickname"),
        nickname = profile.nickname.as_deref().unwrap_or("(not set)")
    )?;
    Ok(())
}

fn resolve_nickname_input(value: Option<String>, current: Option<&str>) -> anyhow::Result<String> {
    match value {
        Some(value) => Ok(value.trim().to_string()),
        None => prompt_for_nickname(current),
    }
}

fn prompt_for_nickname(current: Option<&str>) -> anyhow::Result<String> {
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        anyhow::bail!(say!("cli.nickname_value_missing_pass_a_value_or_run_in"));
    }

    let prompt = current
        .filter(|nick| !nick.is_empty())
        .map(|nick| format!(say!("cli.nickname_nick"), nick = nick))
        .unwrap_or_else(|| "Nickname: ".to_string());
    print!("{}", prompt);
    io::stdout().flush()?;

    let mut input = String::new();
    let read = io::stdin()
        .read_line(&mut input)
        .context("failed to read nickname")?;
    if read == 0 {
        anyhow::bail!("nickname prompt ended before a value was provided");
    }

    let trimmed = input.trim().to_string();
    if trimmed.is_empty() {
        if let Some(current) = current.filter(|nick| !nick.is_empty()) {
            return Ok(current.to_string());
        }
    }
    Ok(trimmed)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::{load_identity_profile, set_local_nickname};
    use super::{profile_id_line, prompt_for_nickname};
    use std::io::IsTerminal;

    #[test]
    fn profile_id_keeps_the_same_value_on_screen_and_in_pipes() {
        assert_eq!(profile_id_line("example", true), "ID:        example");
        assert_eq!(profile_id_line("example", false), "DID:       example");
    }

    #[cfg(unix)]
    #[test]
    fn identity_profile_reports_three_nickname_path_states() {
        use std::os::unix::fs::PermissionsExt;

        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let did_dir = dir.path().join("did");
        std::fs::create_dir_all(&did_dir).unwrap();
        let nickname_path = did_dir.join("nickname.enc");

        // Absent: no nickname file means no nickname and no error.
        let absent = rt.block_on(load_identity_profile(dir.path())).unwrap();
        assert_eq!(absent.nickname, None);

        // Stored but unreadable: the check must report it, not read absence.
        std::fs::write(&nickname_path, b"permission-denied").unwrap();

        std::fs::set_permissions(&did_dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        let denied = std::fs::read(&nickname_path).err();
        let unreadable = rt.block_on(load_identity_profile(dir.path()));
        std::fs::set_permissions(&did_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let Some(_denied) = denied else {
            eprintln!("skipping: running with permission override (root)");
            return;
        };

        let err = unreadable.expect_err("storage error must not be read as absence");
        let message = format!("{err:#}");
        // One prefix, the file path, then the operating-system reason.
        assert!(
            message.starts_with(&format!(
                "nickname unreadable: {}: ",
                nickname_path.display()
            )),
            "{message}"
        );
        assert_eq!(
            message.matches("nickname unreadable").count(),
            1,
            "{message}"
        );

        // Present: the nickname is returned with no error.
        let data_dir = tempfile::tempdir().unwrap();
        let (signing_key, _did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        drop(signing_key);
        elastos_identity::save_nickname(data_dir.path(), "owner").unwrap();
        let present = rt.block_on(load_identity_profile(data_dir.path())).unwrap();
        assert_eq!(present.nickname.as_deref(), Some("owner"));
    }

    #[cfg(unix)]
    #[test]
    fn set_nickname_refuses_an_unreadable_store_and_keeps_the_file() {
        use std::os::unix::fs::PermissionsExt;

        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (signing_key, _did) = elastos_identity::load_or_create_did(dir.path()).unwrap();
        drop(signing_key);
        elastos_identity::save_nickname(dir.path(), "owner").unwrap();
        let nickname_path = dir.path().join("did").join("nickname.enc");
        let did_dir = nickname_path.parent().unwrap().to_path_buf();
        let before = std::fs::read(&nickname_path).unwrap();

        // The file exists and holds a real value; only reading it is denied.
        std::fs::set_permissions(&did_dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        let denied = std::fs::read(&nickname_path).err();
        let set = rt.block_on(set_local_nickname(dir.path(), Some("intruder".to_string())));
        std::fs::set_permissions(&did_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let Some(_denied) = denied else {
            eprintln!("skipping: running with permission override (root)");
            return;
        };

        let err = set.expect_err("a set on an unreadable nickname must be refused");
        let message = format!("{err:#}");
        assert!(
            message.starts_with(&format!(
                "nickname unreadable: {}: ",
                nickname_path.display()
            )),
            "{message}"
        );
        assert_eq!(
            message.matches("nickname unreadable").count(),
            1,
            "{message}"
        );
        assert_eq!(
            std::fs::read(&nickname_path).unwrap(),
            before,
            "the refusal must leave the stored nickname untouched"
        );
        // The stored value still reads back, so the file was not rewritten.
        let after = rt.block_on(load_identity_profile(dir.path())).unwrap();
        assert_eq!(after.nickname.as_deref(), Some("owner"));
    }

    #[test]
    fn nickname_validation_rejects_empty() {
        assert!(elastos_identity::validate_nickname("   ").is_err());
    }

    #[test]
    fn nickname_validation_rejects_control_chars() {
        assert!(elastos_identity::validate_nickname("bad\nnick").is_err());
    }

    #[test]
    fn nickname_validation_accepts_simple_value() {
        assert!(elastos_identity::validate_nickname("owner").is_ok());
    }

    #[test]
    fn prompt_without_tty_and_without_value_would_fail() {
        // The helper must not silently invent a nickname when there is no tty.
        if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
            assert!(prompt_for_nickname(None).is_err());
        }
    }
}
