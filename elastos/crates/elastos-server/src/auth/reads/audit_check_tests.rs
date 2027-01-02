//! A start that refuses the audit record says what the owner's command says.
use super::super::super::*;
use super::{check_home_audit, not_intact, start_refusal};
use crate::gateway_cmd::{verify_auth_audit_after_prepare, verify_ready_after_prepare};

fn event(index: u64) -> RuntimeAuditEventV1 {
    RuntimeAuditEventV1 {
        schema: RuntimeAuditEventV1::SCHEMA.to_string(),
        event_id: format!("audit:start:{index}"),
        event_type: "test.audit".to_string(),
        principal_id: None,
        proof_binding_id: None,
        session_id: None,
        challenge_id: None,
        capsule_id: None,
        result: "allowed".to_string(),
        reason: format!("event {index}"),
        occurred_at: index,
        signer_did: None,
        signature: None,
    }
}

/// The two files of a record with three entries, and the sign-in file as it was
/// before the third.
struct Record {
    _home: tempfile::TempDir,
    dir: PathBuf,
    files: [PathBuf; 2],
    bytes: [Vec<u8>; 2],
    older: Vec<u8>,
}

impl Record {
    fn new() -> anyhow::Result<Self> {
        let home = tempfile::tempdir()?;
        let dir = home.path().canonicalize()?;
        append_audit_event(&dir, event(1))?;
        append_audit_event(&dir, event(2))?;
        let files = [auth_state_path(&dir)?, audit_chain_activation_path(&dir)?];
        let older = std::fs::read(&files[0])?;
        append_audit_event(&dir, event(3))?;
        let bytes = [std::fs::read(&files[0])?, std::fs::read(&files[1])?];
        Ok(Self {
            _home: home,
            dir,
            files,
            bytes,
            older,
        })
    }

    fn put(&self, state: &[u8], mark: &[u8]) -> anyhow::Result<()> {
        std::fs::write(&self.files[0], state)?;
        std::fs::write(&self.files[1], mark)?;
        Ok(())
    }
}

#[test]
fn a_refused_start_says_what_the_owners_check_says() -> anyhow::Result<()> {
    let record = Record::new()?;
    let [state, mark] = record.bytes.clone();
    verify_ready_after_prepare(&record.dir)?;
    assert_eq!(start_refusal(&record.dir), None);

    let mut changed: Value = serde_json::from_slice(&state)?;
    changed["audit"][1]["reason"] = "nothing happened".into();
    let changed = serde_json::to_vec(&changed)?;
    let mut other_mark: Value = serde_json::from_slice(&mark)?;
    let signature = other_mark["signature"].as_str().context("signature")?;
    let first = if signature.starts_with('0') { "1" } else { "0" };
    other_mark["signature"] = format!("{first}{}", &signature[1..]).into();
    let other_mark = serde_json::to_vec(&other_mark)?;
    let cases: [(&str, &[u8], &[u8], &str); 5] = [
        ("a changed entry", &changed, &mark, "Record 2 was changed."),
        (
            "an older copy",
            &record.older,
            &mark,
            "An older copy was put back.",
        ),
        (
            "a changed end mark",
            &state,
            &other_mark,
            super::MARK_CHANGED,
        ),
        (
            "half an end mark",
            &state,
            &mark[..mark.len() / 2],
            super::MARK_CHANGED,
        ),
        (
            "half a record",
            &state[..state.len() / 2],
            &mark,
            "Its file was changed or damaged.",
        ),
    ];
    for (what, state, mark, names) in cases {
        record.put(state, mark)?;
        let owner = not_intact(&check_home_audit(&record.dir).err().context(what)?);
        assert!(owner.contains(names), "{what}: {owner}");
        for start in [verify_ready_after_prepare, verify_auth_audit_after_prepare] {
            let said = format!("{:#}", start(&record.dir).err().context(what)?);
            assert!(said.contains(&owner), "{what}: {said}");
            for words in [
                "Home did not start.",
                "Home changed nothing in the record.",
                "elastos security verify-audit",
                "a complete backup",
            ] {
                assert!(said.contains(words), "{what}: {said}");
            }
            for inside in [
                "chain",
                "checkpoint",
                "activation",
                "signature verification",
            ] {
                assert!(!said.contains(inside), "{what}: {said}");
            }
        }
        // Neither the refusal nor its words touch the record.
        assert_eq!(std::fs::read(&record.files[0])?, state, "{what}");
        assert_eq!(std::fs::read(&record.files[1])?, mark, "{what}");
    }
    record.put(&state, &mark)?;
    verify_ready_after_prepare(&record.dir)?;
    Ok(())
}

/// A start accepts a missing end mark, so it may not be blamed when Home did not
/// start for another reason. Other refusals keep their own words.
#[test]
fn another_reason_keeps_its_own_words() -> anyhow::Result<()> {
    let record = Record::new()?;
    std::fs::remove_file(&record.files[1])?;
    assert!(check_home_audit(&record.dir).is_err());
    assert_eq!(start_refusal(&record.dir), None);
    verify_ready_after_prepare(&record.dir)?;

    let empty = tempfile::tempdir()?;
    assert_eq!(start_refusal(&empty.path().canonicalize()?), None);
    Ok(())
}

#[test]
fn a_look_makes_nothing_and_takes_a_link_for_no_new_home() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    assert!(load_auth_state(home.path())?.audit.is_empty());
    assert_eq!(std::fs::read_dir(home.path())?.count(), 0);

    // A Home whose folder is away is not a new one.
    let away = home.path().join("away");
    assert!(load_auth_state(&away).is_err());
    assert!(crate::shared_files::home_is_locked(&away));
    assert!(!away.exists());

    // A folder of somebody else, or one that is not there, under Home's name.
    for place in ["", "nowhere"] {
        let elsewhere = tempfile::tempdir()?;
        let link = home.path().join("ElastOS");
        std::os::unix::fs::symlink(elsewhere.path().join(place), &link)?;
        assert!(load_auth_state(home.path()).is_err(), "{place}");
        assert!(
            verify_auth_audit_chain_ready(home.path()).is_err(),
            "{place}"
        );
        std::fs::remove_file(&link)?;
        assert_eq!(std::fs::read_dir(elsewhere.path())?.count(), 0);
    }

    // A start makes the folder, before any helper gets its fence.
    verify_auth_audit_chain_ready(home.path())?;
    assert!(home.path().join("ElastOS/System/Auth").is_dir());
    Ok(())
}
