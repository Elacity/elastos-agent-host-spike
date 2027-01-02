use super::*;

const CANDIDATE_PID: u32 = 42001;
const PREVIOUS_PID: u32 = 42002;

// Model durable checkpoints using the real signed update's staged files.
impl InstallTransaction {
    pub(crate) fn interrupt_before_restart_plan(&self, staging: bool) {
        let mut journal = self.read_journal().unwrap().unwrap();
        assert_eq!(journal.phase, Phase::Prepared);
        assert_eq!(
            journal.restart.take().unwrap().phase,
            RestartPhase::CandidatePending
        );
        assert!(!journal.support.is_empty());
        journal.schema = "elastos.install-transaction/v3".into();
        if staging {
            journal.phase = Phase::Staging;
            // An interrupted support copy has no authority over live bytes.
            fs::write(
                self.data_dir.join(support::SCRATCH).join("stage-0"),
                b"partial",
            )
            .unwrap();
        }
        self.write_journal(&journal).unwrap();
    }

    pub(crate) fn interrupt_activation(&self) {
        let mut journal = self.read_journal().unwrap().unwrap();
        assert_eq!(journal.phase, Phase::Prepared);
        journal.phase = Phase::Committing;
        self.write_journal(&journal).unwrap();
        let id = ReleaseFile::RuntimeBinary;
        fs::rename(self.scratch(id, STAGE), &self.destinations[&id]).unwrap();
    }

    pub(crate) fn interrupt_restoration(&self) {
        let mut journal = self.read_journal().unwrap().unwrap();
        assert_eq!(journal.phase, Phase::Committed);
        let restart = journal.restart.as_mut().unwrap();
        assert_eq!(restart.phase, RestartPhase::CandidatePending);
        journal.phase = Phase::Recovering;
        restart.phase = RestartPhase::Restoring;
        self.write_journal(&journal).unwrap();
    }

    /// The record beside `binary` of an update that started `pid` as Home and
    /// stands at `phase`. The installed program is good for either release.
    pub(crate) fn record_started_home(
        data: &Path,
        binary: &Path,
        phase: RestartPhase,
        generation: &str,
        pid: u32,
    ) -> PathBuf {
        let (installed, mode, _) = file_state(binary).unwrap().unwrap();
        let previous = matches!(
            phase,
            RestartPhase::PreviousRunning | RestartPhase::PreviousReady
        );
        let journal = Journal {
            schema: "elastos.install-transaction/v4".into(),
            transaction_id: "e".repeat(32),
            data_dir: fs::canonicalize(data).unwrap(),
            binary_basename: binary.file_name().unwrap().to_str().unwrap().into(),
            phase: if previous {
                Phase::Recovering
            } else {
                Phase::Committed
            },
            entries: ReleaseFile::ALL
                .map(|id| Entry {
                    id,
                    original_sha256: Some(installed.clone()),
                    original_mode: Some(mode),
                    staged_sha256: installed.clone(),
                    staged_mode: mode,
                })
                .into(),
            restart: Some(RestartRecord {
                plan: RestartPlan {
                    previous_binary_sha256: installed.clone(),
                    ..restart_plan()
                },
                phase,
                generation: generation.into(),
                pid: Some(pid),
                process_start: Some("Thu Dec 24 11:22:33 2026".into()),
                boot: None,
            }),
            support: Vec::new(),
            pending_capsule_records: false,
        };
        validate_restart_record(&journal).unwrap();
        let path = Self::pending_recovery_path(binary).unwrap();
        let mut file = open_new(&path, 0o600).unwrap();
        file.write_all(&serde_json::to_vec(&journal).unwrap())
            .unwrap();
        path
    }
}

struct RestartFixture {
    root: tempfile::TempDir,
    data: PathBuf,
    binary: PathBuf,
}

impl RestartFixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let resolved = fs::canonicalize(root.path()).unwrap();
        let data = resolved.join("data");
        let binary = resolved.join("custom-bin/runtime");
        fs::create_dir(&data).unwrap();
        fs::create_dir(binary.parent().unwrap()).unwrap();
        write_new(&data.join("owner-data"), b"owner data before update", 0o600).unwrap();
        let fixture = Self { root, data, binary };
        let writer = fixture.writer();
        for id in ReleaseFile::ALL {
            let path = &writer.destinations[&id];
            writer.check_parent(path.parent().unwrap(), true).unwrap();
            write_new(path, &old_bytes(id), old_mode(id)).unwrap();
        }
        drop(writer);
        fixture
    }

    fn writer(&self) -> InstallTransaction {
        InstallTransaction::acquire(&self.data, &self.binary).unwrap()
    }

    fn prepared(&self) -> InstallTransaction {
        let writer = self.writer();
        prepare_release(&writer);
        writer.prepare_restart(restart_plan()).unwrap();
        writer
    }

    fn activated(&self) -> InstallTransaction {
        let writer = self.prepared();
        writer.commit_checked(|| Ok(())).unwrap();
        writer
    }

    fn assert_release(&self, writer: &InstallTransaction, previous: bool) {
        for id in ReleaseFile::ALL {
            let expected = if previous {
                old_bytes(id)
            } else {
                new_bytes(id)
            };
            let mode = if previous {
                old_mode(id)
            } else if id == ReleaseFile::RuntimeBinary {
                0o755
            } else {
                old_mode(id)
            };
            assert!(state_matches(
                &file_state(&writer.destinations[&id]).unwrap(),
                Some(&sha256(&expected)),
                Some(mode),
            ));
        }
    }

    fn write_new_owner_data(&self) {
        fs::write(self.data.join("owner-data"), b"owner data after activation").unwrap();
        fs::create_dir(self.data.join("chats")).unwrap();
        write_new(
            &self.data.join("chats/new-chat"),
            b"new chat written by candidate",
            0o600,
        )
        .unwrap();
    }

    fn assert_new_owner_data(&self) {
        assert_eq!(
            fs::read(self.data.join("owner-data")).unwrap(),
            b"owner data after activation",
        );
        assert_eq!(
            fs::read(self.data.join("chats/new-chat")).unwrap(),
            b"new chat written by candidate",
        );
    }

    fn snapshot(&self) -> BTreeMap<PathBuf, (u32, Option<Vec<u8>>)> {
        fn collect(root: &Path, path: &Path, out: &mut BTreeMap<PathBuf, (u32, Option<Vec<u8>>)>) {
            let metadata = fs::symlink_metadata(path).unwrap();
            let bytes = metadata.is_file().then(|| fs::read(path).unwrap());
            out.insert(
                path.strip_prefix(root).unwrap().into(),
                (metadata.mode(), bytes),
            );
            if metadata.is_dir() {
                for entry in fs::read_dir(path).unwrap() {
                    collect(root, &entry.unwrap().path(), out);
                }
            }
        }
        let mut snapshot = BTreeMap::new();
        collect(self.root.path(), self.root.path(), &mut snapshot);
        snapshot
    }
}

fn old_bytes(id: ReleaseFile) -> Vec<u8> {
    if id == ReleaseFile::Sources {
        return br#"{"schema":"elastos.trusted-sources/v1","sources":[{"name":"fixture","installed_version":"0.7.0"}]}"#.to_vec();
    }
    format!("previous release {}", id.name()).into_bytes()
}

fn new_bytes(id: ReleaseFile) -> Vec<u8> {
    if id == ReleaseFile::Sources {
        return br#"{"schema":"elastos.trusted-sources/v1","sources":[{"name":"fixture","installed_version":"0.7.1"}]}"#.to_vec();
    }
    format!("candidate release {}", id.name()).into_bytes()
}

fn old_mode(id: ReleaseFile) -> u32 {
    if id == ReleaseFile::RuntimeBinary {
        0o750
    } else if matches!(id, ReleaseFile::ReleaseHead | ReleaseFile::ReleaseManifest) {
        0o600
    } else {
        0o640
    }
}

fn restart_plan() -> RestartPlan {
    RestartPlan {
        request_id: "c".repeat(32),
        controller_sha256: sha256(b"verified controller"),
        launch_plan_sha256: sha256(b"private launch plan"),
        support_sha256: sha256(b"frozen support"),
        support_paths: Default::default(),
        previous_version: "0.7.0".into(),
        candidate_version: "0.7.1".into(),
        previous_binary_sha256: sha256(&old_bytes(ReleaseFile::RuntimeBinary)),
    }
}

/// v2.0.2 does not know "candidate_undecided". Its reader has the same shape as
/// this one: a closed list of words. Such a reader refuses the journal and
/// changes nothing, so it can neither finish the update nor remove the copy.
#[test]
fn a_reader_refuses_a_restart_word_it_does_not_know_and_keeps_every_file() {
    let fixture = RestartFixture::new();
    let writer = fixture.activated();
    let claim = started(&writer, false);
    writer
        .record_undecided(&claim.generation, CANDIDATE_PID)
        .unwrap();
    let path = writer.journal_path();
    let journal = fs::read_to_string(&path).unwrap();
    assert!(journal.contains("\"candidate_undecided\""));
    fs::write(
        &path,
        journal.replace("candidate_undecided", "a_later_word"),
    )
    .unwrap();
    let before = fixture.snapshot();
    let refused = |error: anyhow::Error| {
        assert!(
            format!("{error:#}").contains("unknown variant"),
            "{error:#}"
        );
    };
    refused(writer.restart_record().unwrap_err());
    refused(writer.recover().unwrap_err());
    refused(writer.restore_for_restart().unwrap_err());
    refused(writer.finish_restart().unwrap_err());
    refused(pending_restart_recovery(&fixture.data, &fixture.binary, || Ok(false)).unwrap_err());
    assert!(InstallTransaction::has_pending_recovery(&fixture.binary));
    assert_eq!(fixture.snapshot(), before);
}

/// Both steps of a candidate that is good.
fn record_good(writer: &InstallTransaction, generation: &str) {
    writer.record_undecided(generation, CANDIDATE_PID).unwrap();
    writer.record_ready(generation, CANDIDATE_PID).unwrap();
}

#[test]
fn plan_from_an_older_controller_without_support_paths_still_parses() {
    let mut value = serde_json::to_value(restart_plan()).unwrap();
    assert!(value.get("support_paths").is_none(), "empty set is omitted");
    value.as_object_mut().unwrap().remove("support_paths");
    let plan: RestartPlan = serde_json::from_value(value).unwrap();
    assert!(plan.support_paths.is_empty());
}

fn prepare_release(writer: &InstallTransaction) {
    let files = ReleaseFile::ALL.map(|id| (id, new_bytes(id)));
    let borrowed = files.each_ref().map(|(id, bytes)| (*id, bytes.as_slice()));
    writer.prepare(&borrowed).unwrap();
}

fn started(writer: &InstallTransaction, previous: bool) -> RestartRecord {
    let claim = writer.claim_start(previous).unwrap();
    writer
        .record_started(
            &claim.generation,
            if previous {
                PREVIOUS_PID
            } else {
                CANDIDATE_PID
            },
            "Sat Oct 3 11:22:33 2026".into(),
        )
        .unwrap();
    writer.restart_record().unwrap()
}

fn assert_no_transaction_scratch(writer: &InstallTransaction) {
    assert!(!writer.journal_path().exists());
    for item in fs::read_dir(&writer.data_dir).unwrap() {
        let name = item.unwrap().file_name();
        assert!(
            !name
                .as_encoded_bytes()
                .starts_with(support::SCRATCH.as_bytes()),
            "{name:?}"
        );
    }
    for parent in writer.parents() {
        for directory in [STAGE, ROLLBACK] {
            assert!(!parent.join(directory).exists());
        }
    }
}

/// Only a computer that is known to have restarted ends a claimed start that has
/// no process number; a start with one is judged by its process.
#[test]
fn a_claim_ends_only_with_a_known_restart_of_the_computer() {
    let fixture = RestartFixture::new();
    let writer = fixture.activated();
    let mut claim = writer.claim_start(false).unwrap();
    let (then, other) = (claim.boot.clone(), Some("another start".to_owned()));
    assert!(then.is_some() && claim.start_may_run_unrecorded());
    assert!(claim.start_may_run_unrecorded_in(then));
    assert!(claim.start_may_run_unrecorded_in(None));
    assert!(!claim.start_may_run_unrecorded_in(other.clone()));
    claim.boot = None;
    assert!(claim.start_may_run_unrecorded_in(other));
    assert!(claim.start_may_run_unrecorded_in(None));
}

#[test]
fn pre_restart_recovery_consumes_unchanged_v3_staging_and_prepared_state() {
    for phase in [Phase::Staging, Phase::Prepared] {
        let fixture = RestartFixture::new();
        let writer = fixture.writer();
        prepare_release(&writer);
        let mut journal = writer.read_journal().unwrap().unwrap();
        assert_eq!(journal.schema, "elastos.install-transaction/v3");
        if phase == Phase::Staging {
            journal.phase = phase;
            writer.write_journal(&journal).unwrap();
            // An interrupted staging copy can leave both finalized and partial files.
            let id = ReleaseFile::ReleaseManifest;
            fs::remove_file(writer.scratch(id, STAGE)).unwrap();
            fs::remove_file(writer.scratch(id, ROLLBACK)).unwrap();
            write_new(&writer.partial(id, STAGE), b"partial candidate", 0o640).unwrap();
        }
        fixture.write_new_owner_data();
        drop(writer);
        let writer = fixture.writer();
        assert!(writer.restart_record_if_any().unwrap().is_none());
        assert!(writer.recover_before_restart().unwrap());
        fixture.assert_release(&writer, true);
        fixture.assert_new_owner_data();
        assert_no_transaction_scratch(&writer);
        assert!(!writer.recover_before_restart().unwrap());
        assert!(writer.restart_record_if_any().unwrap().is_none());
    }
}

#[test]
fn pre_restart_recovery_preserves_v4_and_v3_activation_for_their_own_recovery_owner() {
    for activated in [false, true] {
        let fixture = RestartFixture::new();
        let writer = if activated {
            fixture.activated()
        } else {
            fixture.prepared()
        };
        let before = fixture.snapshot();
        assert!(writer.restart_record_if_any().unwrap().is_some());
        assert!(!writer.recover_before_restart().unwrap());
        assert_eq!(fixture.snapshot(), before);
    }
    for phase in [Phase::Committing, Phase::Committed] {
        let fixture = RestartFixture::new();
        let writer = fixture.writer();
        prepare_release(&writer);
        let mut journal = writer.read_journal().unwrap().unwrap();
        journal.phase = phase;
        writer.write_journal(&journal).unwrap();
        let count = if phase == Phase::Committed {
            journal.entries.len()
        } else {
            2
        };
        for entry in journal.entries.iter().take(count) {
            fs::rename(
                writer.scratch(entry.id, STAGE),
                &writer.destinations[&entry.id],
            )
            .unwrap();
        }
        fixture.write_new_owner_data();
        drop(writer);
        let writer = fixture.writer();
        let before = fixture.snapshot();
        assert!(writer.restart_record_if_any().unwrap().is_none());
        assert!(writer.recover_before_restart().is_err());
        assert_eq!(fixture.snapshot(), before);
        fixture.assert_new_owner_data();
    }
}

#[test]
fn restart_requires_a_complete_previous_release_and_its_exact_binary_binding() {
    for missing_previous_file in [false, true] {
        let fixture = RestartFixture::new();
        let writer = fixture.writer();
        if missing_previous_file {
            fs::remove_file(&writer.destinations[&ReleaseFile::ReleaseHead]).unwrap();
        }
        prepare_release(&writer);
        let mut plan = restart_plan();
        if !missing_previous_file {
            plan.previous_binary_sha256 = sha256(b"another previous Runtime");
        }
        let before = fixture.snapshot();
        assert!(writer.prepare_restart(plan).is_err());
        assert_eq!(fixture.snapshot(), before);
        assert!(writer.read_journal().unwrap().unwrap().restart.is_none());
    }
}

#[test]
fn candidate_success_retains_verified_rollback_until_exact_generation_is_ready() {
    let fixture = RestartFixture::new();
    let writer = fixture.activated();
    fixture.assert_release(&writer, false);
    fixture.write_new_owner_data();
    for id in ReleaseFile::ALL {
        assert!(state_matches(
            &file_state(&writer.scratch(id, ROLLBACK)).unwrap(),
            Some(&sha256(&old_bytes(id))),
            Some(old_mode(id)),
        ));
    }
    let before = fixture.snapshot();
    assert!(writer.finish_restart().is_err());
    assert_eq!(fixture.snapshot(), before);

    let claim = writer.claim_start(false).unwrap();
    assert_eq!(claim.phase, RestartPhase::CandidateStartClaimed);
    assert_eq!(claim.generation.len(), 32);
    let before = fixture.snapshot();
    assert!(writer.claim_start(false).is_err());
    assert!(writer.claim_start(true).is_err());
    assert!(writer
        .record_ready(&claim.generation, CANDIDATE_PID)
        .is_err());
    assert!(writer
        .record_started("wrong-generation", CANDIDATE_PID, "birth".into())
        .is_err());
    assert!(writer
        .record_started(&claim.generation, 0, "birth".into())
        .is_err());
    assert!(writer
        .record_started(&claim.generation, CANDIDATE_PID, String::new())
        .is_err());
    assert_eq!(fixture.snapshot(), before);

    writer
        .record_started(&claim.generation, CANDIDATE_PID, "birth".into())
        .unwrap();
    let before = fixture.snapshot();
    assert!(writer.finish_restart().is_err());
    // Ready follows undecided, never the running state.
    assert!(writer
        .record_ready(&claim.generation, CANDIDATE_PID)
        .is_err());
    assert!(writer
        .record_undecided("wrong-generation", CANDIDATE_PID)
        .is_err());
    assert!(writer
        .record_ready("wrong-generation", CANDIDATE_PID)
        .is_err());
    assert!(writer
        .record_ready(&claim.generation, PREVIOUS_PID)
        .is_err());
    assert_eq!(fixture.snapshot(), before);
    record_good(&writer, &claim.generation);
    let before = fixture.snapshot();
    assert!(writer.restore_for_restart().is_err());
    assert!(writer
        .record_ready(&claim.generation, CANDIDATE_PID)
        .is_err());
    assert_eq!(fixture.snapshot(), before);
    // A record that was not proven good counts as a start that failed.
    writer.withdraw_ready().unwrap();
    assert_eq!(
        writer.restart_record().unwrap().phase,
        RestartPhase::CandidateUndecided
    );
    let before = fixture.snapshot();
    assert!(writer.finish_restart().is_err());
    assert_eq!(fixture.snapshot(), before);
    writer
        .record_ready(&claim.generation, CANDIDATE_PID)
        .unwrap();
    writer.finish_restart().unwrap();

    fixture.assert_release(&writer, false);
    fixture.assert_new_owner_data();
    assert_no_transaction_scratch(&writer);
    assert!(writer.restart_record().is_err());
}

#[test]
fn automatic_rollback_receipt_follows_a_ready_home_and_never_holds_it_back() {
    for linked in [false, true] {
        let fixture = RestartFixture::new();
        let writer = fixture.activated();
        let path = fixture.data.join("update-controller/last-rollback.json");
        started(&writer, false);
        writer.restore_for_restart().unwrap();
        let previous = started(&writer, true);
        assert!(writer.finish_restart().is_err());
        assert!(!path.exists());
        writer
            .record_ready(&previous.generation, PREVIOUS_PID)
            .unwrap();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(path.parent().unwrap())
            .unwrap();
        let owner_data = fixture.data.join("owner-data");
        let before = fs::read(&owner_data).unwrap();
        if linked {
            std::os::unix::fs::symlink(&owner_data, &path).unwrap();
        }
        // The previous Home is verified and ready. A record that cannot be
        // saved is reported; it must not stop that Home from starting again.
        writer.finish_restart().unwrap();
        assert_no_transaction_scratch(&writer);
        assert_eq!(fs::read(&owner_data).unwrap(), before);
        assert_eq!(fs::read_link(&path).is_ok(), linked);
        if !linked {
            let event: serde_json::Value =
                serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            assert_eq!(event["event"], "update.rollback.automatic");
            assert_eq!(event["request_id"], previous.plan.request_id);
            assert_eq!(event["generation"], previous.generation);
            assert_eq!(event["from"], "0.7.1");
            assert_eq!(event["to"], "0.7.0");
        }
    }
}

/// A power cut while a failed app folder is deleted must not leave half of it
/// installed: recovery accepts only a whole folder or none.
#[test]
fn power_loss_while_a_failed_support_folder_is_deleted_still_restores() -> anyhow::Result<()> {
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    let live = fixture.data.join("tools/app");
    let candidate = fixture.root.path().join("candidate");
    for (folder, bytes) in [(&live, b"old"), (&candidate, b"new")] {
        fs::create_dir_all(folder)?;
        for name in ["first", "second"] {
            write_new(&folder.join(name), bytes, 0o600)?;
        }
    }
    prepare_release(&writer);
    writer.prepare_support(&[("tools/app".into(), candidate)])?;
    writer.activate_artifacts_for_support()?;
    assert_eq!(fs::read(live.join("first"))?, b"new");
    let mut journal = writer.read_journal()?.unwrap();
    journal.phase = Phase::Recovering;
    writer.write_journal(&journal)?;
    support::restore(&writer, &journal.support)?;
    assert_eq!(fs::read(live.join("first"))?, b"old");
    // The whole failed folder left the live path in one step.
    let scratch = fixture.data.join(support::SCRATCH);
    let discarded = scratch.join("activate-0");
    for name in ["first", "second"] {
        assert_eq!(
            fs::read(discarded.join(name)).ok().as_deref(),
            Some(&b"new"[..])
        );
    }
    // Power fails with that folder half deleted, before the old one is back.
    fs::remove_file(discarded.join("first"))?;
    fs::rename(&live, scratch.join("restore-0"))?;
    drop(writer);
    let writer = fixture.writer();
    writer.recover()?;
    fixture.assert_release(&writer, true);
    for name in ["first", "second"] {
        assert_eq!(fs::read(live.join(name))?, b"old");
    }
    assert_no_transaction_scratch(&writer);
    Ok(())
}

#[test]
fn candidate_failure_restores_complete_release_preserves_new_data_and_claims_previous_once() {
    // Pending covers refusal before spawn; claimed covers a loader failure;
    // running covers a crashed or stopped candidate before readiness.
    for candidate_phase in [
        RestartPhase::CandidatePending,
        RestartPhase::CandidateStartClaimed,
        RestartPhase::CandidateRunning,
    ] {
        let fixture = RestartFixture::new();
        let writer = fixture.activated();
        if candidate_phase == RestartPhase::CandidateStartClaimed {
            writer.claim_start(false).unwrap();
        } else if candidate_phase == RestartPhase::CandidateRunning {
            started(&writer, false);
        }
        fixture.write_new_owner_data();
        writer.restore_for_restart().unwrap();
        fixture.assert_release(&writer, true);
        fixture.assert_new_owner_data();
        let restored = writer.restart_record().unwrap();
        assert_eq!(restored.phase, RestartPhase::Restored);
        assert!(restored.generation.is_empty());
        assert!(restored.pid.is_none());
        assert!(restored.process_start.is_none());
        let before = fixture.snapshot();
        assert!(writer.claim_start(false).is_err());
        assert!(writer.finish_restart().is_err());
        assert_eq!(fixture.snapshot(), before);
        let previous = writer.claim_start(true).unwrap();
        drop(writer);

        let writer = fixture.writer();
        let before = fixture.snapshot();
        assert!(writer.claim_start(true).is_err());
        assert!(writer.claim_start(false).is_err());
        assert!(writer.restore_for_restart().is_err());
        assert_eq!(fixture.snapshot(), before);
        writer
            .record_started(&previous.generation, PREVIOUS_PID, "previous birth".into())
            .unwrap();
        writer
            .record_ready(&previous.generation, PREVIOUS_PID)
            .unwrap();
        writer.finish_restart().unwrap();
        fixture.assert_release(&writer, true);
        fixture.assert_new_owner_data();
        assert_no_transaction_scratch(&writer);
    }
}

#[test]
fn previous_start_failure_is_a_durable_terminal_refusal_without_a_second_claim() {
    for running in [false, true] {
        let fixture = RestartFixture::new();
        let writer = fixture.activated();
        writer.claim_start(false).unwrap();
        fixture.write_new_owner_data();
        writer.restore_for_restart().unwrap();
        let claim = writer.claim_start(true).unwrap();
        if running {
            writer
                .record_started(&claim.generation, PREVIOUS_PID, "previous birth".into())
                .unwrap();
        }
        drop(writer);

        let writer = fixture.writer();
        let before = fixture.snapshot();
        assert!(writer.claim_start(true).is_err());
        assert!(writer.claim_start(false).is_err());
        assert!(writer.restore_for_restart().is_err());
        assert!(writer.recover().is_err());
        assert!(writer.abort().is_err());
        assert!(writer.finish_restart().is_err());
        assert_eq!(fixture.snapshot(), before);
        fixture.assert_release(&writer, true);
        fixture.assert_new_owner_data();
    }
}

#[test]
fn a_new_writer_keeps_ambiguous_candidate_start_for_the_restart_controller() {
    for running in [false, true] {
        let fixture = RestartFixture::new();
        let writer = fixture.activated();
        let claim = writer.claim_start(false).unwrap();
        if running {
            writer
                .record_started(&claim.generation, CANDIDATE_PID, "candidate birth".into())
                .unwrap();
        }
        fixture.write_new_owner_data();
        drop(writer);

        let writer = fixture.writer();
        let before = fixture.snapshot();
        assert!(writer.recover().is_err());
        assert!(writer.abort().is_err());
        assert!(writer.claim_start(false).is_err());
        assert!(writer.claim_start(true).is_err());
        assert_eq!(fixture.snapshot(), before);
        fixture.assert_release(&writer, false);
        fixture.assert_new_owner_data();
        assert_eq!(
            writer.restart_record().unwrap().generation,
            claim.generation
        );
    }
}

#[test]
fn every_interrupted_activation_prefix_restores_before_one_previous_start() {
    for count in 0..=ReleaseFile::ALL.len() {
        let fixture = RestartFixture::new();
        let writer = fixture.prepared();
        let mut journal = writer.read_journal().unwrap().unwrap();
        journal.phase = Phase::Committing;
        writer.write_journal(&journal).unwrap();
        for entry in journal.entries.iter().take(count) {
            fs::rename(
                writer.scratch(entry.id, STAGE),
                &writer.destinations[&entry.id],
            )
            .unwrap();
        }
        fixture.write_new_owner_data();
        drop(writer);

        let writer = fixture.writer();
        let before = fixture.snapshot();
        assert!(writer.recover().is_err());
        assert!(writer.claim_start(false).is_err());
        assert!(writer.claim_start(true).is_err());
        assert_eq!(fixture.snapshot(), before);
        writer.restore_for_restart().unwrap();
        fixture.assert_release(&writer, true);
        fixture.assert_new_owner_data();
        let previous = started(&writer, true);
        writer
            .record_ready(&previous.generation, PREVIOUS_PID)
            .unwrap();
        writer.finish_restart().unwrap();
        assert_no_transaction_scratch(&writer);
    }
}

#[test]
fn activation_failure_restores_and_retains_the_previous_start_claim() {
    for failure in 0..=ReleaseFile::ALL.len() {
        let fixture = RestartFixture::new();
        let writer = fixture.prepared();
        fixture.write_new_owner_data();
        let result = writer.commit_with(
            |id| {
                if ReleaseFile::ALL.get(failure) == Some(&id) {
                    anyhow::bail!("injected activation refusal");
                }
                Ok(())
            },
            || {
                if failure == ReleaseFile::ALL.len() {
                    anyhow::bail!("injected post-activation refusal");
                }
                Ok(())
            },
        );
        assert!(result.is_err());
        fixture.assert_release(&writer, true);
        fixture.assert_new_owner_data();
        assert_eq!(
            writer.restart_record().unwrap().phase,
            RestartPhase::Restored
        );
        let before = fixture.snapshot();
        assert!(writer.claim_start(false).is_err());
        assert!(writer.finish_restart().is_err());
        assert_eq!(fixture.snapshot(), before);
        let previous = started(&writer, true);
        writer
            .record_ready(&previous.generation, PREVIOUS_PID)
            .unwrap();
        writer.finish_restart().unwrap();
        assert_no_transaction_scratch(&writer);
    }
}

#[test]
fn every_interrupted_restoration_prefix_resumes_without_losing_new_data() {
    for count in 0..=ReleaseFile::ALL.len() {
        let fixture = RestartFixture::new();
        let writer = fixture.activated();
        started(&writer, false);
        let mut journal = writer.read_journal().unwrap().unwrap();
        journal.phase = Phase::Recovering;
        let restart = journal.restart.as_mut().unwrap();
        restart.phase = RestartPhase::Restoring;
        restart.generation.clear();
        restart.pid = None;
        restart.process_start = None;
        writer.write_journal(&journal).unwrap();
        for entry in journal.entries.iter().take(count) {
            fs::rename(
                writer.scratch(entry.id, ROLLBACK),
                &writer.destinations[&entry.id],
            )
            .unwrap();
        }
        fixture.write_new_owner_data();
        drop(writer);

        let writer = fixture.writer();
        let before = fixture.snapshot();
        assert!(writer.recover().is_err());
        assert!(writer.claim_start(true).is_err());
        assert_eq!(fixture.snapshot(), before);
        writer.restore_for_restart().unwrap();
        fixture.assert_release(&writer, true);
        fixture.assert_new_owner_data();
        assert_eq!(
            writer.restart_record().unwrap().phase,
            RestartPhase::Restored
        );
        assert!(writer.claim_start(true).is_ok());
        assert!(writer.claim_start(true).is_err());
    }
}

#[test]
fn a_failed_previous_start_is_retried_only_on_the_unchanged_restored_release() {
    for running in [false, true] {
        let fixture = RestartFixture::new();
        let writer = fixture.activated();
        assert!(writer.retire_previous_start().is_err());
        started(&writer, false);
        assert!(writer.retire_previous_start().is_err());
        writer.restore_for_restart().unwrap();
        assert!(writer.retire_previous_start().is_err());
        let failed = if running {
            started(&writer, true)
        } else {
            writer.claim_start(true).unwrap()
        };
        fixture.write_new_owner_data();
        writer.retire_previous_start().unwrap();
        let retired = writer.restart_record().unwrap();
        assert_eq!(retired.phase, RestartPhase::Restored);
        assert!(retired.generation.is_empty() && retired.pid.is_none());
        assert!(retired.process_start.is_none());
        fixture.assert_release(&writer, true);
        fixture.assert_new_owner_data();
        // Only the new claim's generation may start; the failed one is refused.
        let retry = writer.claim_start(true).unwrap();
        assert_ne!(retry.generation, failed.generation);
        assert!(authorize_host_start_with_generation(
            &fixture.data,
            &fixture.binary,
            Some(&failed.generation),
            PREVIOUS_PID
        )
        .is_err());
        writer
            .record_started(
                &retry.generation,
                PREVIOUS_PID,
                "Sat Oct 3 11:22:34 2026".into(),
            )
            .unwrap();
        writer
            .record_ready(&retry.generation, PREVIOUS_PID)
            .unwrap();
        assert!(writer.retire_previous_start().is_err());
        writer.finish_restart().unwrap();
        assert_no_transaction_scratch(&writer);
    }
    // A changed release file keeps the claim and every file in place.
    let fixture = RestartFixture::new();
    let writer = fixture.activated();
    started(&writer, false);
    writer.restore_for_restart().unwrap();
    started(&writer, true);
    fs::write(
        &writer.destinations[&ReleaseFile::Components],
        b"foreign components",
    )
    .unwrap();
    let before = fixture.snapshot();
    assert!(writer.retire_previous_start().is_err());
    assert_eq!(fixture.snapshot(), before);
    assert_eq!(
        writer.restart_record().unwrap().phase,
        RestartPhase::PreviousRunning
    );
}

#[test]
fn restart_journal_refuses_malformed_identity_and_phase_before_any_file_change() {
    use serde_json::{json, Value};
    type Mutation = (&'static str, fn(&mut Value));
    let mutations: &[Mutation] = &[
        ("v1 with restart", |v| {
            v["schema"] = json!("elastos.install-transaction/v1")
        }),
        ("restart schema without restart", |v| {
            v["restart"] = Value::Null
        }),
        ("transaction length", |v| v["transaction_id"] = json!("a")),
        ("transaction alphabet", |v| {
            v["transaction_id"] = json!("g".repeat(32))
        }),
        ("foreign data root", |v| {
            v["data_dir"] = json!("/foreign/data")
        }),
        ("foreign binary basename", |v| {
            v["binary_basename"] = json!("foreign")
        }),
        ("missing release file", |v| {
            v["entries"].as_array_mut().unwrap().pop();
        }),
        ("duplicate release file", |v| {
            v["entries"][4] = v["entries"][0].clone()
        }),
        ("staged hash", |v| {
            v["entries"][1]["staged_sha256"] = json!("bad")
        }),
        ("original hash", |v| {
            v["entries"][1]["original_sha256"] = json!("g".repeat(64))
        }),
        ("missing previous file", |v| {
            v["entries"][1]["original_sha256"] = Value::Null;
            v["entries"][1]["original_mode"] = Value::Null;
        }),
        ("missing previous mode", |v| {
            v["entries"][1]["original_mode"] = Value::Null
        }),
        ("unsafe previous mode", |v| {
            v["entries"][1]["original_mode"] = json!(0o666)
        }),
        ("unsafe candidate mode", |v| {
            v["entries"][1]["staged_mode"] = json!(0o666)
        }),
        ("special candidate mode", |v| {
            v["entries"][0]["staged_mode"] = json!(0o4755)
        }),
        ("controller hash", |v| {
            v["restart"]["plan"]["controller_sha256"] = json!("bad")
        }),
        ("request identity length", |v| {
            v["restart"]["plan"]["request_id"] = json!("c")
        }),
        ("request identity alphabet", |v| {
            v["restart"]["plan"]["request_id"] = json!("g".repeat(32))
        }),
        ("launch plan hash", |v| {
            v["restart"]["plan"]["launch_plan_sha256"] = json!("bad")
        }),
        ("support hash", |v| {
            v["restart"]["plan"]["support_sha256"] = json!("bad")
        }),
        ("previous binary binding", |v| {
            v["restart"]["plan"]["previous_binary_sha256"] = json!("a".repeat(64))
        }),
        ("previous version", |v| {
            v["restart"]["plan"]["previous_version"] = json!("latest")
        }),
        ("candidate version", |v| {
            v["restart"]["plan"]["candidate_version"] = json!("latest")
        }),
        ("unknown restart field", |v| {
            v["restart"]["extra"] = json!(true)
        }),
        ("unknown restart phase", |v| {
            v["restart"]["phase"] = json!("restart_again")
        }),
        ("candidate outer phase", |v| v["phase"] = json!("prepared")),
        ("previous outer phase", |v| {
            v["restart"]["phase"] = json!("previous_running")
        }),
        ("pending claimed identity", |v| {
            v["restart"]["phase"] = json!("candidate_pending")
        }),
        ("claimed running identity", |v| {
            v["restart"]["phase"] = json!("candidate_start_claimed")
        }),
        ("restoring claimed identity", |v| {
            v["phase"] = json!("recovering");
            v["restart"]["phase"] = json!("restoring");
        }),
        ("restored claimed identity", |v| {
            v["phase"] = json!("recovering");
            v["restart"]["phase"] = json!("restored");
        }),
        ("generation length", |v| {
            v["restart"]["generation"] = json!("a")
        }),
        ("generation alphabet", |v| {
            v["restart"]["generation"] = json!("g".repeat(32))
        }),
        ("missing running pid", |v| v["restart"]["pid"] = Value::Null),
        ("zero running pid", |v| v["restart"]["pid"] = json!(0)),
        ("missing running birth", |v| {
            v["restart"]["process_start"] = Value::Null
        }),
        ("empty running birth", |v| {
            v["restart"]["process_start"] = json!("")
        }),
        ("empty start of the computer", |v| {
            v["restart"]["phase"] = json!("candidate_start_claimed");
            v["restart"]["pid"] = Value::Null;
            v["restart"]["process_start"] = Value::Null;
            v["restart"]["boot"] = json!("");
        }),
        ("start of the computer beside a process", |v| {
            v["restart"]["boot"] = json!("another start")
        }),
        ("oversized running birth", |v| {
            v["restart"]["process_start"] = json!("a".repeat(129))
        }),
    ];
    for &(name, mutate) in mutations {
        let fixture = RestartFixture::new();
        let writer = fixture.activated();
        let running = started(&writer, false);
        fixture.write_new_owner_data();
        let mut journal: Value =
            serde_json::from_slice(&fs::read(writer.journal_path()).unwrap()).unwrap();
        mutate(&mut journal);
        fs::write(writer.journal_path(), serde_json::to_vec(&journal).unwrap()).unwrap();
        let before = fixture.snapshot();
        assert!(writer.read_journal().is_err(), "{name}");
        assert!(writer.restart_record().is_err(), "{name}");
        assert!(writer.recover().is_err(), "{name}");
        assert!(writer.restore_for_restart().is_err(), "{name}");
        assert!(writer.claim_start(false).is_err(), "{name}");
        assert!(writer.claim_start(true).is_err(), "{name}");
        assert!(writer.finish_restart().is_err(), "{name}");
        assert!(
            authorize_host_start_with_generation(
                &fixture.data,
                &fixture.binary,
                Some(&running.generation),
                CANDIDATE_PID,
            )
            .is_err(),
            "host start: {name}"
        );
        assert_eq!(fixture.snapshot(), before, "{name}");
        fixture.assert_new_owner_data();
    }
}

#[test]
fn foreign_live_or_scratch_changes_preserve_the_whole_set_on_restore_and_cleanup_refusal() {
    for ready in [false, true] {
        for tamper in [
            "live bytes",
            "live mode",
            "rollback bytes",
            "rollback mode",
            "foreign scratch",
        ] {
            let fixture = RestartFixture::new();
            let writer = fixture.activated();
            let running = started(&writer, false);
            if ready {
                record_good(&writer, &running.generation);
            }
            fixture.write_new_owner_data();
            match tamper {
                "live bytes" => fs::write(
                    &writer.destinations[&ReleaseFile::Sources],
                    b"owner changed release file",
                )
                .unwrap(),
                "live mode" => fs::set_permissions(
                    &writer.destinations[&ReleaseFile::Sources],
                    fs::Permissions::from_mode(0o600),
                )
                .unwrap(),
                "rollback bytes" => fs::write(
                    writer.scratch(ReleaseFile::Components, ROLLBACK),
                    b"foreign rollback",
                )
                .unwrap(),
                "rollback mode" => fs::set_permissions(
                    writer.scratch(ReleaseFile::Components, ROLLBACK),
                    fs::Permissions::from_mode(0o600),
                )
                .unwrap(),
                "foreign scratch" => write_new(
                    &writer
                        .scratch(ReleaseFile::RuntimeBinary, ROLLBACK)
                        .parent()
                        .unwrap()
                        .join("foreign"),
                    b"foreign scratch",
                    0o600,
                )
                .unwrap(),
                _ => unreachable!(),
            }
            let before = fixture.snapshot();
            assert!(
                writer.restore_for_restart().is_err(),
                "{tamper}, ready={ready}"
            );
            assert!(writer.finish_restart().is_err(), "{tamper}, ready={ready}");
            assert_eq!(fixture.snapshot(), before, "{tamper}, ready={ready}");
            fixture.assert_new_owner_data();
        }
    }
}

#[test]
fn cli_transaction_refusals_name_cli_recovery_and_preserve_release_files() {
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    prepare_release(&writer);
    let before = fixture.snapshot();
    for result in [
        authorize_host_start_with_generation(&fixture.data, &fixture.binary, None, CANDIDATE_PID),
        refuse_pending_home_start(&fixture.data, &fixture.binary),
    ] {
        let message = result.unwrap_err().to_string();
        assert!(message.contains("Run `elastos update` again"), "{message}");
        assert!(!message.contains("controller"), "{message}");
        assert_eq!(fixture.snapshot(), before);
    }
    writer.recover().unwrap();
    fixture.assert_release(&writer, true);
    assert!(authorize_host_start_with_generation(
        &fixture.data,
        &fixture.binary,
        None,
        CANDIDATE_PID
    )
    .is_ok());
    assert!(refuse_pending_home_start(&fixture.data, &fixture.binary).is_ok());
}

#[test]
fn controller_transaction_refusals_keep_the_controller_recovery_owner() {
    let fixture = RestartFixture::new();
    let writer = fixture.activated();
    let before = fixture.snapshot();
    for result in [
        authorize_host_start_with_generation(&fixture.data, &fixture.binary, None, CANDIDATE_PID),
        refuse_pending_home_start(&fixture.data, &fixture.binary),
    ] {
        let message = result.unwrap_err().to_string();
        assert!(message.contains("`elastos home --browser`"), "{message}");
        assert!(!message.contains("`elastos update`"), "{message}");
        assert_eq!(fixture.snapshot(), before);
    }
    assert!(writer.recover().is_err());
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn a_new_release_ends_its_first_start_on_an_older_linux_and_the_earlier_one_starts() {
    struct ThisLinux;
    impl Drop for ThisLinux {
        fn drop(&mut self) {
            LANDLOCK_FOR_TEST.set(None);
        }
    }
    let _restore = ThisLinux;
    let fixture = RestartFixture::new();
    let writer = fixture.activated();
    let start = |claim: &RestartRecord, pid| {
        let generation = Some(claim.generation.as_str());
        authorize_host_start_with_generation(&fixture.data, &fixture.binary, generation, pid)
    };
    let candidate = started(&writer, false);
    let before = fixture.snapshot();
    // No Landlock at all, Linux 5.13 to 5.18, and Linux 5.19 to 6.1.
    for version in [-1, 1, 2] {
        LANDLOCK_FOR_TEST.set(Some(version));
        let message = start(&candidate, CANDIDATE_PID).unwrap_err().to_string();
        assert!(message.contains("needs Linux 6.2 or newer"), "{message}");
        assert_eq!(fixture.snapshot(), before, "{version}");
    }
    LANDLOCK_FOR_TEST.set(Some(3));
    start(&candidate, CANDIDATE_PID).unwrap();
    // The computer this test runs on starts the helpers, so it passes as well.
    LANDLOCK_FOR_TEST.set(None);
    start(&candidate, CANDIDATE_PID).unwrap();

    writer.restore_for_restart().unwrap();
    let previous = started(&writer, true);
    LANDLOCK_FOR_TEST.set(Some(1));
    start(&previous, PREVIOUS_PID).unwrap();
}

#[test]
fn host_start_fence_admits_only_the_claimed_generation_and_binary() {
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    assert!(authorize_host_start_with_generation(
        &fixture.data,
        &fixture.binary,
        None,
        CANDIDATE_PID
    )
    .is_ok());
    drop(writer);
    let writer = fixture.activated();
    let before = fixture.snapshot();
    assert!(authorize_host_start_with_generation(
        &fixture.data,
        &fixture.binary,
        None,
        CANDIDATE_PID
    )
    .is_err());
    assert!(authorize_host_start_with_generation(
        &fixture.data,
        &fixture.binary,
        Some(&"a".repeat(32)),
        CANDIDATE_PID
    )
    .is_err());
    assert_eq!(fixture.snapshot(), before);
    let claim = writer.claim_start(false).unwrap();
    assert!(authorize_host_start_with_generation(
        &fixture.data,
        &fixture.binary,
        Some(&claim.generation),
        CANDIDATE_PID
    )
    .is_ok());
    writer
        .record_started(&claim.generation, CANDIDATE_PID, "candidate birth".into())
        .unwrap();
    let before = fixture.snapshot();
    assert!(authorize_host_start_with_generation(
        &fixture.data,
        &fixture.binary,
        Some(&claim.generation),
        PREVIOUS_PID
    )
    .is_err());
    assert!(authorize_host_start_with_generation(
        &fixture.data,
        &fixture.binary,
        Some(&"a".repeat(32)),
        CANDIDATE_PID
    )
    .is_err());
    assert_eq!(fixture.snapshot(), before);

    fs::write(&fixture.binary, b"foreign runtime").unwrap();
    let before = fixture.snapshot();
    assert!(authorize_host_start_with_generation(
        &fixture.data,
        &fixture.binary,
        Some(&claim.generation),
        CANDIDATE_PID
    )
    .is_err());
    assert_eq!(fixture.snapshot(), before);
    fs::write(&fixture.binary, new_bytes(ReleaseFile::RuntimeBinary)).unwrap();
    writer.restore_for_restart().unwrap();
    let previous = writer.claim_start(true).unwrap();
    assert_ne!(previous.generation, claim.generation);
    let before = fixture.snapshot();
    assert!(authorize_host_start_with_generation(
        &fixture.data,
        &fixture.binary,
        Some(&claim.generation),
        PREVIOUS_PID
    )
    .is_err());
    assert_eq!(fixture.snapshot(), before);
    assert!(authorize_host_start_with_generation(
        &fixture.data,
        &fixture.binary,
        Some(&previous.generation),
        PREVIOUS_PID
    )
    .is_ok());
    writer
        .record_started(&previous.generation, PREVIOUS_PID, "previous birth".into())
        .unwrap();
    assert!(authorize_host_start_with_generation(
        &fixture.data,
        &fixture.binary,
        Some(&previous.generation),
        PREVIOUS_PID
    )
    .is_ok());
    writer
        .record_ready(&previous.generation, PREVIOUS_PID)
        .unwrap();
    let before = fixture.snapshot();
    assert!(authorize_host_start_with_generation(
        &fixture.data,
        &fixture.binary,
        Some(&previous.generation),
        PREVIOUS_PID
    )
    .is_err());
    assert_eq!(fixture.snapshot(), before);
}

fn publisher_sentinel(fixture: &RestartFixture) -> Vec<(PathBuf, Vec<u8>)> {
    let mut sentinels = Vec::new();
    for path in [
        publisher_release_head_path(&fixture.data),
        publisher_release_manifest_path(&fixture.data),
    ] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let bytes = format!(
            "Publisher owns {}",
            path.file_name().unwrap().to_str().unwrap()
        )
        .into_bytes();
        write_new(&path, &bytes, 0o600).unwrap();
        sentinels.push((path, bytes));
    }
    sentinels
}

fn assert_sentinels(sentinels: &[(PathBuf, Vec<u8>)]) {
    for (path, bytes) in sentinels {
        assert_eq!(fs::read(path).unwrap(), *bytes);
    }
}

fn move_journal_to_legacy(
    fixture: &RestartFixture,
    writer: InstallTransaction,
    schema: &str,
) -> (InstallTransaction, Vec<(PathBuf, Vec<u8>)>) {
    let mut journal = writer.read_journal().unwrap().unwrap();
    journal.schema = schema.into();
    writer.write_journal(&journal).unwrap();
    drop(writer);
    let publisher = publisher_release_head_path(&fixture.data)
        .parent()
        .unwrap()
        .to_path_buf();
    fs::create_dir_all(publisher.parent().unwrap()).unwrap();
    fs::rename(fixture.data.join("installation"), &publisher).unwrap();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(fixture.data.join("installation"))
        .unwrap();
    let mut sentinels = Vec::new();
    for path in [
        installation_release_head_path(&fixture.data),
        installation_release_manifest_path(&fixture.data),
    ] {
        let bytes = format!(
            "Consumed owner {}",
            path.file_name().unwrap().to_str().unwrap()
        )
        .into_bytes();
        write_new(&path, &bytes, 0o600).unwrap();
        sentinels.push((path, bytes));
    }
    let writer = fixture.writer();
    assert!(!writer.uses_consumed_layout());
    assert_eq!(
        writer.release_head_path(),
        publisher_release_head_path(&fixture.data)
    );
    assert_eq!(
        writer.release_manifest_path(),
        publisher_release_manifest_path(&fixture.data)
    );
    (writer, sentinels)
}

#[test]
fn legacy_v1_recovery_keeps_its_publisher_map_and_object_recovery_only() {
    for phase in [Phase::Staging, Phase::Prepared] {
        let fixture = RestartFixture::new();
        let writer = fixture.writer();
        prepare_release(&writer);
        let mut journal = writer.read_journal().unwrap().unwrap();
        journal.phase = phase;
        writer.write_journal(&journal).unwrap();
        let (writer, sentinels) =
            move_journal_to_legacy(&fixture, writer, "elastos.install-transaction/v1");
        fixture.write_new_owner_data();
        assert!(writer.prepare_restart(restart_plan()).is_err());
        assert!(writer.recover_before_restart().unwrap());
        fixture.assert_release(&writer, true);
        assert_no_transaction_scratch(&writer);
        let before = fixture.snapshot();
        let files = ReleaseFile::ALL.map(|id| (id, new_bytes(id)));
        let borrowed = files.each_ref().map(|(id, bytes)| (*id, bytes.as_slice()));
        assert!(writer.prepare(&borrowed).is_err());
        assert!(writer.prepare_restart(restart_plan()).is_err());
        assert_eq!(fixture.snapshot(), before);
        assert_sentinels(&sentinels);
        fixture.assert_new_owner_data();
        drop(writer);
        assert!(fixture.writer().uses_consumed_layout());
    }
}

#[test]
fn legacy_v2_restore_previous_start_and_cleanup_touch_only_publisher_slots() {
    let fixture = RestartFixture::new();
    let activated = fixture.activated();
    let (writer, sentinels) =
        move_journal_to_legacy(&fixture, activated, "elastos.install-transaction/v2");
    fixture.write_new_owner_data();
    assert!(writer.prepare_restart(restart_plan()).is_err());
    writer.restore_for_restart().unwrap();
    fixture.assert_release(&writer, true);
    let running = started(&writer, true);
    writer
        .record_ready(&running.generation, PREVIOUS_PID)
        .unwrap();
    writer.finish_restart().unwrap();
    assert_no_transaction_scratch(&writer);
    assert!(writer.prepare_restart(restart_plan()).is_err());
    let files = ReleaseFile::ALL.map(|id| (id, new_bytes(id)));
    let borrowed = files.each_ref().map(|(id, bytes)| (*id, bytes.as_slice()));
    assert!(writer.prepare(&borrowed).is_err());
    assert_sentinels(&sentinels);
    fixture.assert_new_owner_data();
}

#[test]
fn consumed_v3_and_v4_activation_recovery_preserve_publisher_publication() {
    for restart in [false, true] {
        let fixture = RestartFixture::new();
        let sentinels = publisher_sentinel(&fixture);
        let writer = if restart {
            fixture.activated()
        } else {
            let writer = fixture.writer();
            prepare_release(&writer);
            writer.activate_artifacts_for_support().unwrap();
            writer
        };
        assert!(writer.uses_consumed_layout());
        assert_eq!(
            writer.read_journal().unwrap().unwrap().schema,
            if restart {
                "elastos.install-transaction/v4"
            } else {
                "elastos.install-transaction/v3"
            }
        );
        fixture.write_new_owner_data();
        if restart {
            writer.restore_for_restart().unwrap();
            let running = started(&writer, true);
            writer
                .record_ready(&running.generation, PREVIOUS_PID)
                .unwrap();
            writer.finish_restart().unwrap();
        } else {
            writer.recover().unwrap();
        }
        fixture.assert_release(&writer, true);
        assert_no_transaction_scratch(&writer);
        assert_sentinels(&sentinels);
        fixture.assert_new_owner_data();
    }
}

#[test]
fn normal_interrupted_binary_components_and_support_seams_keep_all_five_old_backups() {
    for seam in ["binary", "components", "support"] {
        let fixture = RestartFixture::new();
        let sentinels = publisher_sentinel(&fixture);
        let writer = fixture.writer();
        prepare_release(&writer);
        if seam == "binary" {
            let mut journal = writer.read_journal().unwrap().unwrap();
            journal.phase = Phase::Committing;
            writer.write_journal(&journal).unwrap();
            fs::rename(
                writer.scratch(ReleaseFile::RuntimeBinary, STAGE),
                writer.binary_path(),
            )
            .unwrap();
        } else {
            writer.activate_artifacts_for_support().unwrap();
            if seam == "support" {
                write_new(
                    &fixture.data.join("support-owner-file"),
                    b"separately owned support remains",
                    0o600,
                )
                .unwrap();
            }
        }
        for entry in &writer.read_journal().unwrap().unwrap().entries {
            assert_eq!(
                fs::read(writer.scratch(entry.id, ROLLBACK)).unwrap(),
                old_bytes(entry.id),
                "{seam}"
            );
        }
        assert!(InstallationGuard::acquire(writer.binary_path().parent().unwrap()).is_err());
        drop(writer);
        let writer = fixture.writer();
        writer.recover().unwrap();
        fixture.assert_release(&writer, true);
        assert_no_transaction_scratch(&writer);
        assert_sentinels(&sentinels);
        if seam == "support" {
            assert_eq!(
                fs::read(fixture.data.join("support-owner-file")).unwrap(),
                b"separately owned support remains"
            );
        }
    }
}

#[test]
fn normal_admitted_prefix_finishes_all_five_consumed_roles() {
    let fixture = RestartFixture::new();
    let sentinels = publisher_sentinel(&fixture);
    let writer = fixture.writer();
    prepare_release(&writer);
    writer.activate_artifacts_for_support().unwrap();
    writer.commit_checked(|| Ok(())).unwrap();
    fixture.assert_release(&writer, false);
    assert_no_transaction_scratch(&writer);
    assert_sentinels(&sentinels);
}

#[test]
fn cli_support_checks_migration_commit_and_interrupted_cleanup() -> anyhow::Result<()> {
    for step in ["migration", "commit", "cleanup", "missing", "damaged"] {
        let fixture = RestartFixture::new();
        let writer = fixture.writer();
        let live = fixture.data.join("model-catalog.json");
        let candidate = fixture.root.path().join("candidate");
        write_new(&live, b"old", 0o600)?;
        write_new(&candidate, b"new", 0o600)?;
        prepare_release(&writer);
        writer.prepare_support(&[("model-catalog.json".into(), candidate)])?;
        let activation = writer.activate_artifacts_for_support()?;
        let scratch = fixture.data.join(support::SCRATCH);
        let parked = scratch.join("restore-0");
        let mut journal = writer.read_journal()?.unwrap();
        match step {
            "migration" | "commit" => {
                let result = if step == "migration" {
                    fs::write(&live, b"changed")?;
                    activation.authorize_principal_root_migration(&fixture.data)
                } else {
                    writer.commit_with(|_| Ok(fs::write(&live, b"changed")?), || Ok(()))
                };
                assert!(result.is_err());
                fs::write(&live, b"new")?;
            }
            "cleanup" => {
                fs::write(parked, b"late write")?;
                activation.authorize_principal_root_migration(&fixture.data)?;
                writer.commit()?;
                journal.phase = Phase::Committed;
            }
            "missing" => fs::remove_file(parked)?,
            _ => {
                fs::write(parked, b"late write")?;
                let saved = scratch.join("rollback-0");
                fs::write(&saved, b"damaged")?;
                let before = fixture.snapshot();
                assert!(writer.recover().is_err());
                assert_eq!(fixture.snapshot(), before);
                fs::write(&saved, b"old")?;
                support::restore(&writer, &journal.support)?;
                assert_eq!(fs::read(saved)?, b"old");
            }
        }
        let committed = step == "cleanup";
        if !committed {
            writer.abort()?;
            journal.phase = Phase::Recovering;
        }
        // Replay the crash between scratch removal and journal removal.
        writer.write_journal(&journal)?;
        drop(writer);
        let writer = fixture.writer();
        writer.recover()?;
        authorize_host_start(&fixture.data, &fixture.binary)?;
        fixture.assert_release(&writer, !committed);
        assert_eq!(fs::read(live)?, if committed { b"new" } else { b"old" });
        assert_no_transaction_scratch(&writer);
    }
    Ok(())
}

#[test]
fn cli_resumes_retired_support_cleanup() -> anyhow::Result<()> {
    for phase in [Phase::Committed, Phase::Recovering] {
        let fixture = RestartFixture::new();
        let writer = fixture.writer();
        let candidate = fixture.root.path().join("candidate");
        write_new(&candidate, b"new", 0o600)?;
        prepare_release(&writer);
        writer.prepare_support(&[("model-catalog.json".into(), candidate)])?;
        writer.activate_artifacts_for_support()?;
        let scratch = fixture.data.join(support::SCRATCH);
        let retired = scratch.with_added_extension(writer.read_journal()?.unwrap().transaction_id);
        // Stop cleanup at the rename, then replay a crash just after it.
        fs::create_dir(&retired)?;
        let result = if phase == Phase::Committed {
            writer.commit()
        } else {
            writer.abort()
        };
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("cleanup path occupied"));
        assert_eq!(writer.read_journal()?.unwrap().phase, phase);
        fs::remove_dir(&retired)?;
        fs::rename(&scratch, &retired)?;
        assert!(retired.join("stage-0").is_file());
        drop(writer);
        let writer = fixture.writer();
        writer.recover()?;
        fixture.assert_release(&writer, phase == Phase::Recovering);
        assert_no_transaction_scratch(&writer);
    }
    Ok(())
}

impl InstallTransaction {
    fn prepare_support(&self, paths: &[(PathBuf, PathBuf)]) -> anyhow::Result<()> {
        self.prepare_release_support(paths, None)
    }
}

pub(super) fn stage_test_capsule(stage: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let dir = stage.join(name);
    fs::create_dir_all(&dir)?;
    let manifest = crate::setup::release_closure_tests::supervisor_manifest(name, "app");
    fs::write(dir.join("capsule.json"), serde_json::to_vec(&manifest)?)?;
    write_new(&dir.join("rootfs.ext4"), b"rootfs", 0o644)?;
    if name == "big" {
        fs::File::create(dir.join("data"))?.set_len(65 << 20)?;
    }
    Ok(dir)
}

#[test]
fn cli_mixed_root_survives_a_crash_after_recording_capsules() -> anyhow::Result<()> {
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    let stage = fixture.root.path().join("stage");
    let root = stage.join("capsules");
    stage_test_capsule(&root, "probe")?;
    fs::create_dir(fixture.data.join("libexec"))?;
    let tool = stage_test_capsule(&stage, "tool")?;
    prepare_release(&writer);
    writer.prepare_support(&[("capsules".into(), root), ("libexec/tool".into(), tool)])?;
    writer.activate_artifacts_for_support()?;
    let probe = fixture.data.join("capsules/probe");
    let cid = crate::stage_cmd::bundle_cid(&probe).unwrap();
    let scratch = fixture.data.join(support::SCRATCH);
    let retired = scratch.with_added_extension(writer.read_journal()?.unwrap().transaction_id);
    // Interrupt cleanup after CID recording but before scratch retirement.
    fs::create_dir(&retired)?;
    assert!(writer
        .commit()
        .unwrap_err()
        .to_string()
        .contains("cleanup path occupied"));
    assert_eq!(writer.read_journal()?.unwrap().phase, Phase::Committed);
    fs::remove_dir(&retired)?;
    drop(writer);

    let writer = fixture.writer();
    writer.recover()?;
    writer.recover()?;
    fixture.assert_release(&writer, false);
    assert_no_transaction_scratch(&writer);
    assert_eq!(
        crate::setup::recorded_install_cid(&fixture.data, &probe),
        Some(cid)
    );
    assert!(!fixture.data.join("capsules/.install-cids.lock").exists());
    assert!(fixture.data.join("libexec/tool/capsule.json").is_file());
    authorize_host_start(&fixture.data, &fixture.binary)?;
    Ok(())
}

#[test]
fn cli_committed_downgrade_preserves_pending_capsule_records() -> anyhow::Result<()> {
    // The pre-unit-3 CLI reader (83f019db9) rejects unknown journal fields.
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct OlderJournal {
        schema: String,
        transaction_id: String,
        data_dir: PathBuf,
        binary_basename: String,
        phase: Phase,
        entries: Vec<Entry>,
        restart: Option<RestartRecord>,
        support: Vec<support::Entry>,
    }
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    let probe = stage_test_capsule(&fixture.data.join("capsules"), "probe")?;
    crate::setup::write_install_cid(&fixture.data, &probe, &probe)?;
    let old = crate::setup::recorded_install_cid(&fixture.data, &probe).unwrap();
    let candidate = stage_test_capsule(&fixture.root.path().join("stage"), "probe")?;
    fs::write(candidate.join("rootfs.ext4"), b"downgraded")?;
    prepare_release(&writer);
    writer.prepare_support(&[("capsules/probe".into(), candidate)])?;
    writer.activate_artifacts_for_support()?;
    let expected = crate::stage_cmd::bundle_cid(&probe).unwrap();
    assert_ne!(old, expected);
    let before: OlderJournal = serde_json::from_slice(&fs::read(writer.journal_path())?)?;
    assert_eq!(before.schema, "elastos.install-transaction/v3");
    assert_eq!(before.transaction_id.len(), 32);
    assert_eq!(before.data_dir, fixture.data);
    assert_eq!(before.binary_basename, "runtime");
    assert_eq!(before.phase, Phase::Committing);
    assert_eq!(before.entries.len(), ReleaseFile::ALL.len());
    assert!(before.restart.is_none());
    assert_eq!(before.support.len(), 1);

    // Stop at the first cleanup check, leaving the committed journal and scratch intact.
    let stop = fixture.data.join(support::SCRATCH).join("foreign");
    assert!(writer
        .commit_checked(|| Ok(fs::write(&stop, b"stop")?))
        .is_err());
    fs::remove_file(stop)?;
    assert_eq!(writer.read_journal()?.unwrap().phase, Phase::Committed);
    let bytes = fs::read(writer.journal_path())?;
    drop(writer);
    let error = serde_json::from_slice::<OlderJournal>(&bytes)
        .err()
        .expect("an older CLI could discard the pending CID update");
    assert!(
        error.to_string().contains("pending_capsule_records"),
        "{error}"
    );
    assert_eq!(
        crate::setup::recorded_install_cid(&fixture.data, &probe),
        Some(old)
    );
    let writer = fixture.writer();
    writer.recover()?;
    writer.recover()?;
    fixture.assert_release(&writer, false);
    assert_no_transaction_scratch(&writer);
    assert_eq!(
        crate::setup::recorded_install_cid(&fixture.data, &probe),
        Some(expected.clone())
    );
    assert_eq!(
        fs::read_to_string(crate::setup::install_cid_record(&probe)?)?.trim(),
        expected
    );
    authorize_host_start(&fixture.data, &fixture.binary)?;
    Ok(())
}

#[tokio::test]
async fn cli_stages_verified_large_capsules() -> anyhow::Result<()> {
    use crate::setup::{self, release_closure_tests::supervisor_manifest};
    use std::io::Seek;
    let _heavy = crate::test_support::enter_heavy_test().await;
    for (whole, mib) in [(true, 65), (false, 45)] {
        let fixture = RestartFixture::new();
        let writer = fixture.writer();
        let archive = setup::tests::pack_manifest(
            &supervisor_manifest("large", "app"),
            &[("rootfs.ext4", b"rootfs"), ("data", &vec![0; mib << 20])],
        );
        let (home, next, served) = setup::release_closure_tests::signed_closure_with_seed(
            &[("large".into(), archive)],
            &[],
            &[],
            None,
        );
        let bytes = fs::read(home.data.join("components.json"))?;
        let records = crate::capsule_record::UpdateRecords {
            installed: None,
            next,
        };
        let fetch: crate::update::FetchFn = Box::new(move |cid| {
            let bytes = served[&cid].clone();
            Box::pin(async move { Ok(bytes) })
        });
        // Select the optional capsule in the source Home, then exercise both destination layouts.
        fs::create_dir_all(home.data.join("capsules/large"))?;
        fs::write(home.data.join("capsules/large/capsule.json"), b"{}")?;
        let (stage, mut paths) = setup::stage_update_support(
            &home.data,
            &bytes,
            &bytes,
            &setup::detect_platform(),
            &records,
            &fetch,
            &mut (),
        )
        .await?;
        let dest = fixture.data.join("capsules/large");
        if whole {
            paths = vec![("capsules".into(), stage.path().join("capsules"))];
        } else {
            fs::create_dir_all(&dest)?;
            fs::write(dest.join("previous"), b"old")?;
        }
        prepare_release(&writer);
        let payload = stage.path().join("capsules/large/data");
        let mut file = OpenOptions::new().write(true).open(payload)?;
        file.write_all(b"x")?;
        let err = writer
            .prepare_release_support(&paths, Some(&records.next))
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("installed bytes differ"),
            "{err:#}"
        );
        assert!(!fixture.data.join(support::SCRATCH).exists());
        file.rewind()?;
        file.write_all(&[0])?;
        writer.prepare_release_support(&paths, Some(&records.next))?;
        writer.activate_artifacts_for_support()?;
        writer.commit_checked(|| Ok(()))?;
        assert_eq!(fs::metadata(dest.join("data"))?.len(), (mib as u64) << 20);
        assert_eq!(setup::recorded_install_cid(&fixture.data, &dest), None);
        assert!(!setup::install_cid_record(&dest)?.exists());
        assert_no_transaction_scratch(&writer);
    }
    Ok(())
}

#[test]
fn cli_journal_refuses_one_byte_over_the_limit() -> anyhow::Result<()> {
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    prepare_release(&writer);
    let mut journal = writer.read_journal()?.unwrap();
    let size = serde_json::to_vec(&journal)?.len();
    journal
        .binary_basename
        .push_str(&"x".repeat(MAX_JOURNAL as usize + 1 - size));
    let bytes = serde_json::to_vec(&journal)?;
    assert_eq!(bytes.len() as u64, MAX_JOURNAL + 1);
    let expected = "installation journal exceeds size limit";
    assert_eq!(
        writer.write_journal(&journal).unwrap_err().to_string(),
        expected
    );
    assert!(writer.read_journal()?.is_some());
    let path = fixture.data.join("oversized");
    write_new(&path, &bytes, 0o600)?;
    assert_eq!(
        read_journal_file(&path).err().unwrap().to_string(),
        expected
    );
    writer.abort()?;
    Ok(())
}

#[test]
fn cli_full_profile_journal_recovers_offline() -> anyhow::Result<()> {
    use crate::setup::{resolve_install_path, resolve_platform_info, ComponentsManifest};
    let manifest: ComponentsManifest =
        serde_json::from_slice(include_bytes!("../../../../../components.json"))?;
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    let mut names = vec![PathBuf::from("model-catalog.json")];
    let profiles: BTreeSet<_> = ["home", "browser-host"]
        .into_iter()
        .flat_map(|profile| &manifest.profiles[profile].components)
        .collect();
    // As in plan_update_support, the VM image has its own installer.
    let optional = manifest
        .external
        .keys()
        .filter(|name| *name != "browser-vm-image" && !profiles.contains(name))
        .collect();
    for (components, minimum_paths) in [(profiles, 69), (optional, 98)] {
        for name in components {
            let component = &manifest.external[name];
            let Some(info) = resolve_platform_info(component, "linux-arm64") else {
                continue;
            };
            let path = resolve_install_path(component, Some(info)).unwrap();
            names.push(path.into());
            if path.starts_with("capsules/") {
                names.push(Path::new("capsules/.archives").join(sha256(name.as_bytes())));
            }
            if info.binary_path.is_some() {
                names.push(Path::new("bin").join(name));
            }
        }
        assert!(names.len() >= minimum_paths);
    }
    for name in manifest.capsules.keys() {
        let path = Path::new("capsules").join(name);
        if !names.contains(&path) {
            names.push(path);
        }
    }
    names.sort();
    let stage = fixture.root.path().join("stage");
    let mut paths = Vec::new();
    for name in names {
        let dest = fixture.data.join(&name);
        fs::create_dir_all(dest.parent().unwrap())?;
        fs::write(dest, b"old")?;
        let candidate = stage.join(&name);
        fs::create_dir_all(candidate.parent().unwrap())?;
        fs::write(&candidate, b"new")?;
        paths.push((name, candidate));
    }
    prepare_release(&writer);
    writer.prepare_support(&paths)?;
    writer.activate_artifacts_for_support()?;
    let mut journal = writer.read_journal()?.unwrap();
    assert_eq!(journal.support.len(), paths.len());
    journal.phase = Phase::Committed;
    journal.pending_capsule_records = true;
    let size = serde_json::to_vec(&journal)?.len() as u64;
    eprintln!(
        "{} support paths, {size} bytes with pending capsule records",
        paths.len()
    );
    assert!(size <= MAX_JOURNAL);
    drop(writer);
    let writer = fixture.writer();
    writer.recover()?;
    for (path, _) in paths {
        assert_eq!(fs::read(fixture.data.join(path))?, b"old");
    }
    assert_no_transaction_scratch(&writer);
    Ok(())
}

#[test]
fn cli_refuses_an_existing_capsules_folder_over_the_walk_budget() -> anyhow::Result<()> {
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    let installed = fixture.data.join("capsules/big");
    fs::create_dir_all(&installed)?;
    write_new(&installed.join("rootfs.ext4"), b"previous", 0o644)?;
    let big = stage_test_capsule(&fixture.root.path().join("stage"), "big")?;
    prepare_release(&writer);
    let error = writer
        .prepare_support(&[("capsules/big".into(), big)])
        .unwrap_err();
    assert_walk_budget_refusal(&error);
    assert_eq!(fs::read(installed.join("rootfs.ext4"))?, b"previous");
    assert!(!installed.join("data").exists());
    assert!(!fixture.data.join(support::SCRATCH).exists());
    writer.abort()?;
    fixture.assert_release(&writer, true);
    assert_no_transaction_scratch(&writer);
    Ok(())
}

fn assert_walk_budget_refusal(error: &anyhow::Error) {
    assert!(
        matches!(
            error.downcast_ref::<elastos_bundle_identity::Refusal>(),
            Some(elastos_bundle_identity::Refusal::OverBudget {
                limit: "total bytes",
                ..
            })
        ),
        "{error:#}"
    );
}

#[test]
fn cli_refuses_a_capsules_root_when_a_child_exceeds_the_walk_budget() -> anyhow::Result<()> {
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    let stage = fixture.root.path().join("stage");
    stage_test_capsule(&stage, "big")?;
    prepare_release(&writer);
    let error = writer
        .prepare_support(&[("capsules".into(), stage)])
        .unwrap_err();
    assert!(error.is::<elastos_bundle_identity::Refusal>(), "{error:#}");
    assert_walk_budget_refusal(&error);
    assert!(!fixture.data.join("capsules").exists());
    writer.abort()?;
    fixture.assert_release(&writer, true);
    assert_no_transaction_scratch(&writer);
    Ok(())
}

#[test]
fn cli_recovers_capsules_after_interrupted_committed_cleanup() -> anyhow::Result<()> {
    use crate::setup::recorded_install_cid;
    for (whole, after_cleanup) in [(true, false), (true, true), (false, false), (false, true)] {
        let fixture = RestartFixture::new();
        let writer = fixture.writer();
        let stage = fixture.root.path().join("stage");
        let probe = stage_test_capsule(&stage, "probe")?;
        prepare_release(&writer);
        if whole {
            writer.prepare_support(&[("capsules".into(), stage)])?;
        } else {
            let big = stage_test_capsule(&stage, "big")?;
            // Reproduce a stage from a writer that admitted individual
            // folders over budget. Existing transactions still need cleanup.
            support::prepare(
                &writer,
                &[
                    ("capsules/probe".into(), probe),
                    ("capsules/big".into(), big),
                ],
                None,
            )?;
        }
        let probe = fixture.data.join("capsules/probe");
        writer.activate_artifacts_for_support()?;
        let cid = crate::stage_cmd::bundle_cid(&probe).unwrap();
        let scratch = fixture.data.join(support::SCRATCH);
        let interrupt = || Ok(fs::write(scratch.join("foreign"), b"stop")?);
        assert!(writer.commit_checked(interrupt).is_err());
        let mut journal = writer.read_journal()?.unwrap();
        assert_eq!(journal.phase, Phase::Committed);
        if !whole {
            // The older committed journal predates the CLI recovery marker.
            journal.pending_capsule_records = false;
            writer.write_journal(&journal)?;
        }
        fs::remove_file(scratch.join("foreign"))?;
        if !whole && !after_cleanup {
            let before = recorded_install_cid(&fixture.data, &probe);
            fs::write(probe.join("rootfs.ext4"), b"changed")?;
            let error = writer.recover().unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("installed release support changed"),
                "{error:#}"
            );
            assert_eq!(recorded_install_cid(&fixture.data, &probe), before);
            assert!(scratch.is_dir() && writer.journal_path().exists());
            fs::write(probe.join("rootfs.ext4"), b"rootfs")?;
        } else {
            fs::remove_dir_all(scratch)?;
        }
        if after_cleanup {
            writer.cleanup(&journal)?;
            assert!(!writer.journal_path().exists());
        }
        drop(writer);
        let writer = fixture.writer();
        writer.recover()?;
        writer.recover()?;
        fixture.assert_release(&writer, false);
        assert_no_transaction_scratch(&writer);
        let big = fixture.data.join("capsules/big");
        if !whole {
            assert_eq!(fs::metadata(big.join("data"))?.len(), 65 << 20);
        }
        assert_eq!(recorded_install_cid(&fixture.data, &big), None);
        assert_eq!(recorded_install_cid(&fixture.data, &probe), Some(cid));
    }
    Ok(())
}

#[test]
fn staged_support_change_refuses_activation_before_any_release_rename() {
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    fs::create_dir(fixture.data.join("bin")).unwrap();
    let destination = fixture.data.join("bin/fixture-provider");
    write_new(&destination, b"previous support", 0o755).unwrap();
    let candidate = fixture.root.path().join("candidate-provider");
    write_new(&candidate, b"candidate support", 0o755).unwrap();
    prepare_release(&writer);
    writer
        .prepare_support(&[(PathBuf::from("bin/fixture-provider"), candidate)])
        .unwrap();
    fs::write(&destination, b"changed support").unwrap();
    let before = fixture.snapshot();
    let mut renames = 0;
    let error = writer
        .commit_with(
            |_| {
                renames += 1;
                Ok(())
            },
            || Ok(()),
        )
        .unwrap_err();
    assert_eq!(renames, 0);
    assert!(
        error
            .to_string()
            .contains("installed release support changed"),
        "{error:#}"
    );
    fixture.assert_release(&writer, true);
    assert_eq!(
        writer.read_journal().unwrap().unwrap().phase,
        Phase::Prepared
    );
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn staged_support_recovers_interrupted_activation_and_preserves_owner_data() {
    for interruption in [
        "prepared",
        "removed",
        "activated",
        "foreign",
        "foreign metadata",
    ] {
        let fixture = RestartFixture::new();
        let writer = fixture.writer();
        fs::create_dir(fixture.data.join("capsules")).unwrap();
        let destination = fixture.data.join("capsules/system");
        fs::create_dir(&destination).unwrap();
        write_new(&destination.join("system.js"), b"previous System", 0o644).unwrap();
        std::os::unix::fs::symlink("system.js", destination.join("alias.js")).unwrap();
        let candidate = fixture.root.path().join("candidate-system");
        fs::create_dir(&candidate).unwrap();
        write_new(&candidate.join("system.js"), b"candidate System", 0o644).unwrap();
        std::os::unix::fs::symlink("system.js", candidate.join("alias.js")).unwrap();
        prepare_release(&writer);
        writer
            .prepare_support(&[(PathBuf::from("capsules/system"), candidate)])
            .unwrap();
        writer.prepare_restart(restart_plan()).unwrap();
        assert_eq!(
            fs::read(destination.join("system.js")).unwrap(),
            b"previous System"
        );
        if interruption != "prepared" {
            let mut journal = writer.read_journal().unwrap().unwrap();
            journal.phase = Phase::Committing;
            writer.write_journal(&journal).unwrap();
            if interruption == "removed" {
                fs::remove_dir_all(&destination).unwrap();
            } else {
                support::activate(&writer, &journal.support).unwrap();
                if interruption == "foreign metadata" {
                    fs::write(
                        &writer.destinations[&ReleaseFile::Components],
                        b"foreign metadata",
                    )
                    .unwrap();
                }
                if interruption == "foreign" {
                    fs::write(destination.join("system.js"), b"foreign change").unwrap();
                }
            }
        }
        fixture.write_new_owner_data();
        drop(writer);
        let writer = fixture.writer();
        if interruption.starts_with("foreign") {
            let before = fixture.snapshot();
            assert!(writer.restore_for_restart().is_err());
            assert_eq!(fixture.snapshot(), before);
        } else {
            writer.restore_for_restart().unwrap();
            fixture.assert_release(&writer, true);
            writer.verify_support(true).unwrap();
            assert_eq!(
                fs::read(destination.join("system.js")).unwrap(),
                b"previous System"
            );
            assert_eq!(
                fs::read_link(destination.join("alias.js")).unwrap(),
                PathBuf::from("system.js")
            );
            let previous = started(&writer, true);
            writer
                .record_ready(&previous.generation, PREVIOUS_PID)
                .unwrap();
            writer.finish_restart().unwrap();
            assert_no_transaction_scratch(&writer);
            assert!(!fixture.data.join(support::SCRATCH).exists());
        }
        fixture.assert_new_owner_data();
    }
}

/// A support folder that is a component capsule keeps the Home's record of
/// the walk CID of the bytes the transaction verified, so a start after the
/// update reads an accepted folder.
#[test]
fn finished_restart_records_support_capsule_folders() {
    let fixture = RestartFixture::new();
    let destination = fixture.data.join("capsules/probe");
    let manifest = br#"{"schema":"elastos.capsule/v1","version":"0.1.0","name":"probe","role":"app","type":"wasm","entrypoint":"probe.wasm"}"#;
    let candidate = fixture.root.path().join("candidate-probe");
    fs::create_dir_all(candidate.join("probe")).unwrap();
    write_new(&candidate.join("probe/capsule.json"), manifest, 0o644).unwrap();
    write_new(&candidate.join("probe/probe.wasm"), b"\0asm\x01", 0o644).unwrap();
    let writer = fixture.writer();
    prepare_release(&writer);
    writer
        .prepare_support(&[(PathBuf::from("capsules"), candidate)])
        .unwrap();
    writer.prepare_restart(restart_plan()).unwrap();
    writer.commit_checked(|| Ok(())).unwrap();
    let candidate_start = started(&writer, false);
    record_good(&writer, &candidate_start.generation);
    writer.finish_restart().unwrap();
    assert_eq!(
        crate::setup::recorded_install_cid(&fixture.data, &destination),
        Some(crate::stage_cmd::bundle_cid(&destination).unwrap()),
        "the finished update leaves the Home's record of the installed folder"
    );
}

#[test]
fn staged_support_refuses_paths_outside_owned_assets_and_overlapping_runtime() {
    for path in [
        "../owner-data",
        "owner-data",
        "/tmp/fixture",
        "bin",
        "capsules/../owner-data",
        "bin/.elastos.update-stage",
        "tools",
    ] {
        let fixture = RestartFixture::new();
        let writer = fixture.writer();
        prepare_release(&writer);
        let candidate = fixture.root.path().join("candidate-support");
        write_new(&candidate, b"candidate support", 0o644).unwrap();
        let before = fixture.snapshot();
        assert!(
            writer
                .prepare_support(&[(PathBuf::from(path), candidate)])
                .is_err(),
            "{path}"
        );
        assert_eq!(fixture.snapshot(), before);
    }
}

#[test]
fn staged_support_ready_cleanup_can_resume_after_its_scratch_was_removed() {
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    fs::create_dir(fixture.data.join("bin")).unwrap();
    let candidate = fixture.root.path().join("candidate-provider");
    write_new(&candidate, b"candidate provider", 0o755).unwrap();
    prepare_release(&writer);
    writer
        .prepare_support(&[(PathBuf::from("bin/fixture-provider"), candidate)])
        .unwrap();
    writer.prepare_restart(restart_plan()).unwrap();
    writer.commit_checked(|| Ok(())).unwrap();
    let record = started(&writer, false);
    record_good(&writer, &record.generation);
    fs::remove_dir_all(fixture.data.join(support::SCRATCH)).unwrap();
    drop(writer);
    let writer = fixture.writer();
    writer.verify_support(false).unwrap();
    writer.finish_restart().unwrap();
    assert_no_transaction_scratch(&writer);
    assert_eq!(
        fs::read(fixture.data.join("bin/fixture-provider")).unwrap(),
        b"candidate provider"
    );
}

/// Power goes at every step of the last clean-up of an update that replaced one
/// app folder. The next start checks the frozen support and finishes.
#[test]
fn a_stop_at_any_step_of_the_last_cleanup_is_finished_by_the_next_start() {
    use elastos_common::durable_file::stop_after;
    for steps in 0.. {
        assert!(steps < 40, "the clean-up has no place to stop it");
        let fixture = RestartFixture::new();
        let writer = fixture.writer();
        let apps = fixture.data.join("capsules");
        for name in ["probe", "other"] {
            stage_test_capsule(&apps, name).unwrap();
        }
        let next = stage_test_capsule(&fixture.root.path().join("next"), "probe").unwrap();
        fs::write(next.join("index.html"), b"new").unwrap();
        prepare_release(&writer);
        writer
            .prepare_support(&[("capsules/probe".into(), next)])
            .unwrap();
        let mut plan = restart_plan();
        plan.support_paths = std::collections::BTreeSet::from([PathBuf::from("capsules")]);
        plan.support_sha256 = crate::update::support_paths_snapshot(
            &writer.data_dir,
            &plan.support_paths,
            &writer.excluded_paths(),
        )
        .unwrap();
        writer.prepare_restart(plan).unwrap();
        writer.commit_checked(|| Ok(())).unwrap();
        let record = started(&writer, false);
        record_good(&writer, &record.generation);
        let done = stop_after(steps, || writer.finish_restart());
        drop(writer);

        let writer = fixture.writer();
        if writer.journal_path().exists() {
            assert!(done.is_none(), "step {steps}");
            writer.repair_restart_support(false).unwrap();
            crate::update::verify_restart_support(&writer).unwrap();
            writer.finish_restart().unwrap();
        }
        assert_no_transaction_scratch(&writer);
        let probe = fixture.data.join("capsules/probe");
        assert_eq!(fs::read(probe.join("index.html")).unwrap(), b"new");
        assert_eq!(
            crate::setup::recorded_install_cid(&fixture.data, &probe),
            Some(crate::stage_cmd::bundle_cid(&probe).unwrap())
        );
        if let Some(done) = done {
            done.unwrap();
            assert!(steps >= 8);
            break;
        }
    }
}

/// A folder as Home seals the local AI engine: no write permission on any folder.
fn sealed_engine(folder: &Path, bytes: &[u8]) {
    fs::create_dir_all(folder.join("lib")).unwrap();
    write_new(&folder.join("llama-server"), bytes, 0o500).unwrap();
    write_new(&folder.join("lib/ggml"), bytes, 0o400).unwrap();
    for sealed in [folder.join("lib"), folder.to_path_buf()] {
        fs::set_permissions(sealed, fs::Permissions::from_mode(0o500)).unwrap();
    }
}

const ENGINE: &str = "libexec/llama.cpp/b1/host";

fn engine_tree(fixture: &RestartFixture) -> BTreeMap<PathBuf, (u32, Option<Vec<u8>>)> {
    let mut files = fixture.snapshot();
    files.retain(|path, _| path.starts_with("data/libexec"));
    files
}

#[test]
fn an_update_replaces_the_sealed_engine_and_cleans_up_after_it() {
    let fixture = RestartFixture::new();
    let live = fixture.data.join(ENGINE);
    let next = fixture.root.path().join("next");
    sealed_engine(&live, b"old");
    sealed_engine(&next, b"new");
    let modes = |files: BTreeMap<_, (u32, Option<Vec<u8>>)>| {
        files.into_values().map(|file| file.0).collect::<Vec<_>>()
    };
    let before = modes(engine_tree(&fixture));
    let writer = fixture.writer();
    prepare_release(&writer);
    writer
        .prepare_support(&[(PathBuf::from(ENGINE), next)])
        .unwrap();
    writer.prepare_restart(restart_plan()).unwrap();
    writer.commit_checked(|| Ok(())).unwrap();
    let candidate = started(&writer, false);
    record_good(&writer, &candidate.generation);
    writer.finish_restart().unwrap();
    assert_eq!(fs::read(live.join("lib/ggml")).unwrap(), b"new");
    assert_eq!(modes(engine_tree(&fixture)), before);
    assert_no_transaction_scratch(&writer);
    crate::setup::remove_tree(fixture.root.path()).unwrap();
}

/// Power goes at every step while the sealed engine is replaced, installed for the
/// first time, or taken back. The next start has the folder of before, whole.
#[test]
fn a_stop_at_any_step_of_a_sealed_engine_brings_the_folder_of_before_back() {
    use elastos_common::durable_file::stop_after;
    for (installed, undo) in [(true, false), (true, true), (false, false), (false, true)] {
        for steps in 0.. {
            assert!(steps < 40, "the move has no place to stop it");
            let fixture = RestartFixture::new();
            let live = fixture.data.join(ENGINE);
            let next = fixture.root.path().join("next");
            sealed_engine(&next, b"new");
            fs::create_dir_all(live.parent().unwrap()).unwrap();
            if installed {
                sealed_engine(&live, b"old");
            }
            let before = engine_tree(&fixture);
            let writer = fixture.writer();
            prepare_release(&writer);
            writer
                .prepare_support(&[(PathBuf::from(ENGINE), next)])
                .unwrap();
            let mut journal = writer.read_journal().unwrap().unwrap();
            journal.phase = Phase::Committing;
            writer.write_journal(&journal).unwrap();
            let done = if undo {
                support::activate(&writer, &journal.support).unwrap();
                assert_eq!(fs::read(live.join("lib/ggml")).unwrap(), b"new");
                journal.phase = Phase::Recovering;
                writer.write_journal(&journal).unwrap();
                stop_after(steps, || support::restore(&writer, &journal.support))
            } else {
                stop_after(steps, || support::activate(&writer, &journal.support))
            };
            drop(writer);

            let writer = fixture.writer();
            writer
                .recover()
                .unwrap_or_else(|error| panic!("{installed} {undo} step {steps}: {error:#}"));
            assert_eq!(
                engine_tree(&fixture),
                before,
                "{installed} {undo} step {steps}"
            );
            assert_no_transaction_scratch(&writer);
            crate::setup::remove_tree(fixture.root.path()).unwrap();
            if let Some(done) = done {
                done.unwrap();
                assert!(steps > 0, "{installed} {undo}");
                break;
            }
        }
    }
}

/// What the installed Home of a person met: after the new release was in place, the
/// disk went below the free space that Home keeps, and an app of the old release was
/// written once more by a program that had it open.
fn low_disk(fixture: &RestartFixture) -> tests::LowDiskGuard {
    let kept = u128::from(elastos_common::FREE_SPACE_RESERVE_BYTES);
    tests::hold_available_bytes(&fixture.data.join(support::SCRATCH).join("restore-0"), kept)
}

fn late_word(parked: &Path) {
    let file = parked.join("lib/ggml");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let mut open = OpenOptions::new().append(true).open(&file).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o400)).unwrap();
    open.write_all(b", a word written late").unwrap();
}

/// The way back needs no free space: the tree that the update saved goes back to its
/// place itself. Power can go at every step of it, for a plain and a sealed folder.
#[test]
fn a_stop_at_any_step_of_the_way_back_without_room_brings_the_folder_of_before_back() {
    use elastos_common::durable_file::stop_after;
    for sealed in [true, false] {
        for steps in 0.. {
            assert!(steps < 60, "the way back has no place to stop it");
            let case = format!("sealed={sealed}, step {steps}");
            let fixture = RestartFixture::new();
            let live = fixture.data.join(ENGINE);
            let next = fixture.root.path().join("next");
            for (folder, bytes) in [(&live, b"old"), (&next, b"new")] {
                sealed_engine(folder, bytes);
                if !sealed {
                    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
                }
            }
            let before = engine_tree(&fixture);
            let writer = fixture.writer();
            prepare_release(&writer);
            writer
                .prepare_support(&[(PathBuf::from(ENGINE), next)])
                .unwrap();
            writer.prepare_restart(restart_plan()).unwrap();
            writer.commit_checked(|| Ok(())).unwrap();
            assert_eq!(fs::read(live.join("lib/ggml")).unwrap(), b"new");
            late_word(&fixture.data.join(support::SCRATCH).join("restore-0"));
            let _low = low_disk(&fixture);
            let done = stop_after(steps, || writer.restore_for_restart());
            drop(writer);

            let writer = fixture.writer();
            if done.is_none() {
                writer
                    .restore_for_restart()
                    .unwrap_or_else(|error| panic!("{case}: {error:#}"));
            }
            assert_eq!(engine_tree(&fixture), before, "{case}");
            fixture.assert_release(&writer, true);
            let previous = started(&writer, true);
            writer
                .record_ready(&previous.generation, PREVIOUS_PID)
                .unwrap();
            writer.finish_restart().unwrap();
            assert_no_transaction_scratch(&writer);
            crate::setup::remove_tree(fixture.root.path()).unwrap();
            if let Some(done) = done {
                done.unwrap_or_else(|error| panic!("{case}: {error:#}"));
                assert!(steps > 0, "{case}");
                break;
            }
        }
    }
}

/// With room for a second copy the saved tree stays where it is until the end.
#[test]
fn the_way_back_keeps_the_saved_tree_while_there_is_room() {
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    let (live, next) = (fixture.data.join(ENGINE), fixture.root.path().join("next"));
    sealed_engine(&live, b"old");
    sealed_engine(&next, b"new");
    prepare_release(&writer);
    writer
        .prepare_support(&[(PathBuf::from(ENGINE), next)])
        .unwrap();
    writer.prepare_restart(restart_plan()).unwrap();
    writer.commit_checked(|| Ok(())).unwrap();
    let scratch = fixture.data.join(support::SCRATCH);
    late_word(&scratch.join("restore-0"));
    writer.restore_for_restart().unwrap();
    assert_eq!(fs::read(live.join("lib/ggml")).unwrap(), b"old");
    assert_eq!(
        fs::read(scratch.join("rollback-0/lib/ggml")).unwrap(),
        b"old"
    );
    crate::setup::remove_tree(fixture.root.path()).unwrap();
}

/// When the tree of before is changed or gone in every place, nothing is put back.
#[test]
fn the_way_back_refuses_a_changed_saved_tree_and_keeps_every_file() {
    for gone in [false, true] {
        let fixture = RestartFixture::new();
        let writer = fixture.writer();
        let (live, next) = (fixture.data.join(ENGINE), fixture.root.path().join("next"));
        sealed_engine(&live, b"old");
        sealed_engine(&next, b"new");
        prepare_release(&writer);
        writer
            .prepare_support(&[(PathBuf::from(ENGINE), next)])
            .unwrap();
        writer.prepare_restart(restart_plan()).unwrap();
        writer.commit_checked(|| Ok(())).unwrap();
        for saved in ["restore-0", "rollback-0"] {
            let saved = fixture.data.join(support::SCRATCH).join(saved);
            if gone {
                crate::setup::remove_tree(&saved).unwrap();
            } else {
                late_word(&saved);
            }
        }
        let before = fixture.snapshot();
        assert!(writer.restore_for_restart().is_err(), "gone={gone}");
        assert_eq!(fixture.snapshot(), before, "gone={gone}");
        crate::setup::remove_tree(fixture.root.path()).unwrap();
    }
}

/// The disk is full to the last byte when the new Home fails. The updater goes back
/// with the room that it set aside, starts the previous Home and cleans up.
#[test]
fn the_way_back_works_on_a_disk_that_is_full() {
    let spares = |writer: &InstallTransaction| {
        writer
            .spares()
            .iter()
            .map(|spare| spare.exists())
            .collect::<Vec<_>>()
    };
    for stage in ["prepared", "pending", "claimed", "undecided", "ready"] {
        let fixture = RestartFixture::new();
        let writer = if stage == "prepared" {
            let writer = fixture.writer();
            prepare_release(&writer);
            writer
        } else {
            fixture.activated()
        };
        assert_eq!(spares(&writer), [true; 2], "{stage}: nothing is set aside");
        // Full until the room that is set aside is given back.
        let kept = writer.spares();
        let full = std::cell::RefCell::new(None);
        let left = |action: &dyn Fn()| {
            let kept = kept.clone();
            let when = FullDisk::when(move |_| kept.iter().any(|spare| spare.exists()));
            full.replace(Some(when));
            action();
        };
        match stage {
            // The update is refused before anything changed.
            "prepared" => {
                left(&|| writer.abort().unwrap());
                fixture.assert_release(&writer, true);
                assert_no_transaction_scratch(&writer);
                assert_eq!(spares(&writer), [false; 2]);
                continue;
            }
            "pending" => left(&|| ()),
            "claimed" => {
                started(&writer, false);
                left(&|| ());
            }
            "undecided" | "ready" => {
                let claim = started(&writer, false);
                writer
                    .record_undecided(&claim.generation, CANDIDATE_PID)
                    .unwrap();
                if stage == "ready" {
                    writer
                        .record_ready(&claim.generation, CANDIDATE_PID)
                        .unwrap();
                }
                left(&|| writer.withdraw_ready().unwrap());
            }
            _ => unreachable!(),
        }
        writer.restore_for_restart().unwrap();
        fixture.assert_release(&writer, true);
        let previous = started(&writer, true);
        writer
            .record_ready(&previous.generation, PREVIOUS_PID)
            .unwrap();
        writer.finish_restart().unwrap();
        assert_no_transaction_scratch(&writer);
        assert_eq!(spares(&writer), [false; 2], "{stage}");
    }
}

/// The way back begins with the host lock, whose file names the holder.
#[test]
fn the_lock_of_the_way_back_takes_the_room_that_was_set_aside() {
    let fixture = RestartFixture::new();
    let writer = fixture.activated();
    let kept = writer.spares();
    let _full = FullDisk::when(move |path| {
        path.ends_with("host-process.lock") && kept.iter().any(|spare| spare.exists())
    });
    writer.recovery_lock().unwrap();
    assert!(writer.spares().iter().all(|spare| !spare.exists()));
}

/// An update that ends well gives the room back too, and so does one that a program
/// without this room finished: the next update takes its file for its own.
#[test]
fn the_room_for_the_way_back_goes_with_the_update() {
    let spare_size = spare::SPARE_BYTES as u64;
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    for spare in writer.spares() {
        write_new(&spare, b"left by another program", 0o600).unwrap();
    }
    prepare_release(&writer);
    for spare in writer.spares() {
        assert_eq!(fs::metadata(&spare).unwrap().len(), spare_size);
        assert_eq!(fs::metadata(&spare).unwrap().mode() & 0o777, 0o600);
        // No part of it is there twice: a file system could keep that only once.
        let bytes = fs::read(&spare).unwrap();
        let parts: BTreeSet<_> = bytes.chunks(4096).collect();
        assert_eq!(parts.len(), bytes.len().div_ceil(4096));
    }
    writer.commit().unwrap();
    fixture.assert_release(&writer, false);
    for spare in writer.spares() {
        assert!(!spare.exists(), "{}", spare.display());
    }
}

/// Python writes its cache beside an app also while Home goes back.
#[test]
fn a_changed_python_cache_does_not_ask_for_the_free_space_that_home_keeps() {
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    let live = fixture.data.join("libexec/python");
    let cache = live.join("__pycache__/module.cpython-312.pyc");
    fs::create_dir_all(cache.parent().unwrap()).unwrap();
    write_new(&live.join("module.py"), b"old source", 0o644).unwrap();
    write_new(&cache, b"old cache", 0o644).unwrap();
    let next = fixture.root.path().join("next");
    fs::create_dir(&next).unwrap();
    write_new(&next.join("module.py"), b"new source", 0o644).unwrap();
    prepare_release(&writer);
    writer
        .prepare_support(&[(PathBuf::from("libexec/python"), next)])
        .unwrap();
    writer.prepare_restart(restart_plan()).unwrap();
    writer.commit_checked(|| Ok(())).unwrap();
    writer.restore_for_restart().unwrap();
    fs::write(&cache, b"written again").unwrap();
    let kept = u128::from(elastos_common::FREE_SPACE_RESERVE_BYTES);
    let _low = tests::hold_available_bytes(cache.parent().unwrap(), kept);
    writer.restore_for_restart().unwrap();
    assert_eq!(fs::read(&cache).unwrap(), b"old cache");
    let previous = started(&writer, true);
    fs::write(&cache, b"written by the previous Home").unwrap();
    writer.repair_restart_support(true).unwrap();
    assert_eq!(fs::read(&cache).unwrap(), b"old cache");
    writer
        .record_ready(&previous.generation, PREVIOUS_PID)
        .unwrap();
    writer.finish_restart().unwrap();
    assert_no_transaction_scratch(&writer);
}

#[test]
fn staged_support_removal_of_an_uninstalled_component_keeps_its_parents_absent() {
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    prepare_release(&writer);
    writer
        .prepare_support(&[(PathBuf::from("tools/uninstalled-helper"), PathBuf::new())])
        .unwrap();
    writer.prepare_restart(restart_plan()).unwrap();
    writer.commit_checked(|| Ok(())).unwrap();
    assert!(!fixture.data.join("tools").exists());
    writer.verify_support(false).unwrap();
    let record = started(&writer, false);
    record_good(&writer, &record.generation);
    writer.finish_restart().unwrap();
    assert_no_transaction_scratch(&writer);
}

#[test]
fn support_copies_preserve_mtime_and_modes() {
    let fixture = RestartFixture::new();
    let source = fixture.root.path().join("copy-source");
    fs::create_dir(&source).unwrap();
    let file = source.join("module.py");
    write_new(&file, b"value = 1\n", 0o640).unwrap();
    let times = fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH);
    fs::File::open(&file).unwrap().set_times(times).unwrap();
    fs::File::open(&source).unwrap().set_times(times).unwrap();
    std::os::unix::fs::symlink("module.py", source.join("alias.py")).unwrap();
    fs::File::open(&source).unwrap().set_times(times).unwrap();
    let destination = fixture.root.path().join("copy-destination");
    support::copy_tree(&source, &destination).unwrap();
    for relative in ["", "module.py", "alias.py"] {
        let before = fs::symlink_metadata(source.join(relative)).unwrap();
        let after = fs::symlink_metadata(destination.join(relative)).unwrap();
        assert_eq!(before.modified().unwrap(), after.modified().unwrap());
        assert_eq!(before.mode(), after.mode());
    }
}

#[test]
fn pending_python_support_recovers_cache_drift_and_cleans_up() {
    for damage in ["new cache", "old cache", "source", "link", "scratch"] {
        let fixture = RestartFixture::new();
        let writer = fixture.writer();
        let relative = PathBuf::from("libexec/python");
        let destination = fixture.data.join(&relative);
        fs::create_dir_all(destination.join("__pycache__")).unwrap();
        write_new(&destination.join("module.py"), b"old source", 0o644).unwrap();
        write_new(
            &destination.join("__pycache__/module.cpython-312.pyc"),
            b"old cache",
            0o644,
        )
        .unwrap();
        let candidate = fixture.root.path().join("python-candidate");
        fs::create_dir(&candidate).unwrap();
        write_new(&candidate.join("module.py"), b"new source", 0o644).unwrap();
        prepare_release(&writer);
        writer.prepare_support(&[(relative, candidate)]).unwrap();
        writer.prepare_restart(restart_plan()).unwrap();
        writer.commit_checked(|| Ok(())).unwrap();
        assert_eq!(
            fs::read(
                fixture
                    .data
                    .join(support::SCRATCH)
                    .join("stage-0/module.py")
            )
            .unwrap(),
            b"new source"
        );
        assert_eq!(
            fs::read(
                fixture
                    .data
                    .join(support::SCRATCH)
                    .join("rollback-0/module.py")
            )
            .unwrap(),
            b"old source"
        );
        if damage == "old cache" {
            writer.restore_for_restart().unwrap();
            fs::write(
                destination.join("__pycache__/module.cpython-312.pyc"),
                b"rewritten cache",
            )
            .unwrap();
        } else if damage == "source" {
            fs::write(destination.join("module.py"), b"foreign source").unwrap();
        } else {
            fs::create_dir(destination.join("__pycache__")).unwrap();
            let cache = destination.join("__pycache__/module.cpython-312.pyc");
            if damage == "link" {
                std::os::unix::fs::symlink("../module.py", cache).unwrap();
            } else {
                write_new(&cache, b"generated cache", 0o644).unwrap();
            }
        }
        if damage == "scratch" {
            fs::write(
                fixture
                    .data
                    .join(support::SCRATCH)
                    .join("stage-0/module.py"),
                b"changed scratch source",
            )
            .unwrap();
        }
        if matches!(damage, "source" | "link" | "scratch") {
            let before = fixture.snapshot();
            assert!(writer.restore_for_restart().is_err());
            assert_eq!(fixture.snapshot(), before);
            continue;
        }
        writer.restore_for_restart().unwrap();
        writer.verify_support(true).unwrap();
        assert_eq!(
            fs::read(destination.join("__pycache__/module.cpython-312.pyc")).unwrap(),
            b"old cache"
        );
        let previous = started(&writer, true);
        writer
            .record_ready(&previous.generation, PREVIOUS_PID)
            .unwrap();
        writer.finish_restart().unwrap();
        assert_no_transaction_scratch(&writer);
        assert!(!fixture.data.join(support::SCRATCH).exists());
    }
}

#[test]
fn ready_python_support_repairs_exact_candidate_then_allows_undo() {
    for damage in ["cache", "source", "link"] {
        let fixture = RestartFixture::new();
        let writer = fixture.writer();
        let relative = PathBuf::from("libexec/python");
        let destination = fixture.data.join(&relative);
        fs::create_dir_all(&destination).unwrap();
        write_new(&destination.join("module.py"), b"old source", 0o644).unwrap();
        let original = fixture.root.path().join("python-original");
        support::copy_tree(&destination, &original).unwrap();
        let candidate = fixture.root.path().join("python-candidate");
        fs::create_dir(&candidate).unwrap();
        write_new(&candidate.join("module.py"), b"new source", 0o644).unwrap();
        prepare_release(&writer);
        writer
            .prepare_support(&[(relative.clone(), candidate)])
            .unwrap();
        writer.prepare_restart(restart_plan()).unwrap();
        writer.commit_checked(|| Ok(())).unwrap();
        let running = started(&writer, false);
        record_good(&writer, &running.generation);
        fs::create_dir(destination.join("__pycache__")).unwrap();
        write_new(
            &destination.join("__pycache__/module.cpython-312.pyc"),
            b"cache",
            0o644,
        )
        .unwrap();
        assert!(
            writer.verify_support(false).is_err(),
            "full candidate digest detects cache drift"
        );
        if damage == "source" {
            fs::write(destination.join("module.py"), b"changed source").unwrap();
        } else if damage == "link" {
            let cache = destination.join("__pycache__/module.cpython-312.pyc");
            fs::remove_file(&cache).unwrap();
            std::os::unix::fs::symlink("../module.py", cache).unwrap();
        }
        // The recovery owner has stopped the claimed process before this call.
        if damage != "cache" {
            let before = fixture.snapshot();
            assert!(writer.repair_restart_support(false).is_err());
            assert_eq!(fixture.snapshot(), before);
            continue;
        }
        writer.repair_restart_support(false).unwrap();
        writer.verify_support(false).unwrap();
        writer.finish_restart().unwrap();
        assert_no_transaction_scratch(&writer);

        // Undo is a new transaction after recovery has retired the pending journal.
        let files = ReleaseFile::ALL.map(|id| (id, old_bytes(id)));
        let borrowed = files.each_ref().map(|(id, bytes)| (*id, bytes.as_slice()));
        writer.prepare(&borrowed).unwrap();
        writer.prepare_support(&[(relative, original)]).unwrap();
        writer.commit_checked(|| Ok(())).unwrap();
        for id in ReleaseFile::ALL {
            // Undo installs the old bytes as a new candidate. Candidate binaries
            // receive executable mode 0755, rather than the fixture's old 0750.
            let mode = if id == ReleaseFile::RuntimeBinary {
                0o755
            } else {
                old_mode(id)
            };
            assert!(state_matches(
                &file_state(&writer.destinations[&id]).unwrap(),
                Some(&sha256(&old_bytes(id))),
                Some(mode)
            ));
        }
        assert_eq!(
            fs::read(destination.join("module.py")).unwrap(),
            b"old source"
        );
        assert!(!destination.join("__pycache__").exists());
        assert_no_transaction_scratch(&writer);
        assert!(!fixture.data.join(support::SCRATCH).exists());
    }
}

// ---- What an updater before 3.0 leaves after a power cut (older.rs) ----

/// A Home of before whose app `probe` has several files and folders, updated up to
/// the committed release by the updater that is installed.
fn update_of_an_app_with_folders() -> (RestartFixture, InstallTransaction, [PathBuf; 2]) {
    let fixture = RestartFixture::new();
    let live = fixture.data.join("capsules/probe");
    let next = fixture.root.path().join("next/probe");
    for (folder, word) in [(&live, "old"), (&next, "new")] {
        fs::create_dir_all(folder.join("browser/icons")).unwrap();
        for name in [
            "capsule.txt",
            "browser/app.js",
            "browser/style.css",
            "browser/icons/a.png",
        ] {
            let bytes = format!("{word} {name}");
            write_new(&folder.join(name), bytes.as_bytes(), 0o644).unwrap();
        }
        let named = folder.join(format!("only-{word}.txt"));
        write_new(&named, b"", 0o644).unwrap();
    }
    let writer = fixture.writer();
    prepare_release(&writer);
    writer
        .prepare_support(&[("capsules/probe".into(), next.clone())])
        .unwrap();
    writer.prepare_restart(restart_plan()).unwrap();
    let saved = fixture.data.join(support::SCRATCH);
    let copies = [saved.join("rollback-0"), saved.join("stage-0")];
    (fixture, writer, copies)
}

/// Deletes as 2.0.2 did: file by file, in its own place. Leaves what is there after
/// `steps`. `false` when the whole folder was gone before that.
fn delete_in_place(folder: &Path, steps: &mut usize) -> bool {
    let mut names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|it| it.unwrap().path())
        .collect();
    names.sort();
    for path in names {
        if *steps == 0 || path.is_dir() && delete_in_place(&path, steps) {
            return true;
        }
        if path.is_file() {
            fs::remove_file(path).unwrap();
            *steps -= 1;
        }
    }
    if *steps == 0 {
        return true;
    }
    fs::remove_dir(folder).unwrap();
    *steps -= 1;
    false
}

/// The updater of 2.0.2 was deleting the old app to put the new one there, or the new
/// one to put the old one back, when the power went. What is left is part of a saved
/// copy, so the way back is free again.
#[test]
fn an_app_folder_that_an_older_updater_half_deleted_comes_back_whole() {
    for back in [false, true] {
        for cut in 0.. {
            assert!(cut < 40, "the folder never goes");
            let (fixture, writer, copies) = update_of_an_app_with_folders();
            let live = fixture.data.join("capsules/probe");
            if back {
                writer.commit_checked(|| Ok(())).unwrap();
                writer.interrupt_restoration();
            } else {
                writer.interrupt_activation();
            }
            let mut steps = cut;
            let half = delete_in_place(&live, &mut steps);
            drop(writer);

            let writer = fixture.writer();
            if half && cut > 0 {
                let before = fixture.snapshot();
                assert!(writer.restore_for_restart().is_err(), "nothing was wrong");
                assert_eq!(fixture.snapshot(), before);
            }
            // The power goes a second time, while the repair removes what is left.
            let going = fixture.data.join("capsules/.elastos.removing.probe");
            if half && cut % 2 == 1 {
                fs::rename(&live, &going).unwrap();
            }
            let settled = writer.settle_after_power_cut(true).unwrap();
            assert_eq!(settled, Settled::HomeFinishes);
            assert!(!going.exists());
            writer.restore_for_restart().unwrap();
            fixture.assert_release(&writer, true);
            writer.verify_support(true).unwrap();
            assert_eq!(
                support::state(&live).unwrap(),
                support::state(&copies[0]).unwrap()
            );
            if !half {
                assert!(cut > 6);
                break;
            }
        }
    }
}

/// A word that somebody wrote into the half-deleted folder is in no saved copy.
#[test]
fn a_half_deleted_app_folder_with_something_else_in_it_stays() {
    for (name, bytes) in [("browser/app.js", "changed"), ("browser/mine.txt", "mine")] {
        let (fixture, writer, _) = update_of_an_app_with_folders();
        writer.interrupt_activation();
        let live = fixture.data.join("capsules/probe");
        fs::remove_file(live.join("capsule.txt")).unwrap();
        fs::write(live.join(name), bytes).unwrap();
        let before = fixture.snapshot();
        writer.settle_after_power_cut(true).unwrap();
        assert!(writer.restore_for_restart().is_err());
        assert_eq!(fixture.snapshot(), before);
    }
}

/// The last thing that an updater does is to delete the saved copies. Cut there, the
/// installed set is whole, and it does not matter how much of the copies is left.
#[test]
fn a_half_deleted_set_of_saved_copies_holds_nobody_up() {
    for previous in [false, true] {
        for cut in 1.. {
            assert!(cut < 80, "the copies never go");
            let (fixture, writer, _) = update_of_an_app_with_folders();
            writer.commit_checked(|| Ok(())).unwrap();
            if previous {
                writer.restore_for_restart().unwrap();
            }
            let claim = started(&writer, previous);
            match previous {
                true => writer
                    .record_ready(&claim.generation, PREVIOUS_PID)
                    .unwrap(),
                false => record_good(&writer, &claim.generation),
            }
            let mut steps = cut;
            let half = delete_in_place(&fixture.data.join(support::SCRATCH), &mut steps);
            drop(writer);

            let writer = fixture.writer();
            let settled = writer.settle_after_power_cut(true).unwrap();
            assert_eq!(settled, Settled::HomeFinishes);
            writer.repair_restart_support(previous).unwrap();
            writer.finish_restart().unwrap();
            fixture.assert_release(&writer, previous);
            assert_no_transaction_scratch(&writer);
            if !half {
                break;
            }
        }
    }
}

/// The copies stay when the installed set is not whole: then they are the way back.
#[test]
fn saved_copies_stay_while_the_installed_set_is_not_exact() {
    let (fixture, writer, _) = update_of_an_app_with_folders();
    writer.commit_checked(|| Ok(())).unwrap();
    let claim = started(&writer, false);
    record_good(&writer, &claim.generation);
    fs::write(fixture.data.join("capsules/probe/capsule.txt"), b"other").unwrap();
    let before = fixture.snapshot();
    writer.settle_after_power_cut(true).unwrap();
    assert_eq!(fixture.snapshot(), before);
}

/// A start of Home that was noted without its process number could still run. After
/// the computer has started again, it does not.
#[test]
fn a_claimed_start_ends_with_the_restart_of_the_computer() {
    for previous in [false, true] {
        for restarted in [false, true] {
            let fixture = RestartFixture::new();
            let writer = fixture.activated();
            if previous {
                writer.restore_for_restart().unwrap();
            }
            writer.claim_start(previous).unwrap();
            // The updater of 2.0.2 does not note the start of the computer.
            let mut journal = writer.read_journal().unwrap().unwrap();
            journal.restart.as_mut().unwrap().boot = None;
            writer.write_journal(&journal).unwrap();
            let claimed = writer.restart_record().unwrap();
            assert!(claimed.start_may_run_unrecorded());

            let settled = writer.settle_after_power_cut(restarted).unwrap();
            assert_eq!(settled, Settled::HomeFinishes);
            let now = writer.restart_record().unwrap();
            if restarted {
                let expected = match previous {
                    true => RestartPhase::Restored,
                    false => RestartPhase::CandidatePending,
                };
                assert_eq!((now.phase, now.generation.as_str()), (expected, ""));
                writer.restore_for_restart().unwrap();
                fixture.assert_release(&writer, true);
            } else {
                assert_eq!(
                    (now.phase, now.generation),
                    (claimed.phase, claimed.generation)
                );
            }
        }
    }
}

/// The gateway can have written its own receipt before the controller died.
#[test]
fn a_dead_gateway_identifies_the_unrecorded_start_on_this_boot() {
    use crate::runtime_control::gateway_runtime_coord_path;
    for previous in [false, true] {
        let fixture = RestartFixture::new();
        let writer = fixture.activated();
        if previous {
            writer.restore_for_restart().unwrap();
        }
        let claim = writer.claim_start(previous).unwrap();
        let mut journal = writer.read_journal().unwrap().unwrap();
        journal.restart.as_mut().unwrap().boot = None;
        writer.write_journal(&journal).unwrap();
        let _offline = writer.recovery_lock().unwrap();
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = child.id();
        let birth = crate::update_controller::child::process_start(pid).unwrap();
        let path = gateway_runtime_coord_path(&fixture.data);
        let hash = InstallTransaction::installed_program_state(&fixture.binary)
            .unwrap()
            .unwrap();
        let publish = |generation: &str, binary: &str| {
            let coords = serde_json::json!({
                "runtime_kind": "gateway", "api_url": "http://127.0.0.1:1", "attach_secret": "",
                "pid": pid, "process_start": birth, "generation": generation, "binary_sha256": binary
            });
            fs::write(&path, coords.to_string()).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        };
        let look = || {
            writer.settle_after_power_cut(false).unwrap();
            writer.restart_record().unwrap()
        };
        publish(&claim.generation, &hash);
        let live = look();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(live.phase, claim.phase);
        publish(&"a".repeat(32), &hash);
        assert_eq!(look().phase, claim.phase);
        publish(&claim.generation, &sha256(b"another release"));
        assert_eq!(look().phase, claim.phase);
        publish(&claim.generation, &hash);
        let found = look();
        assert_eq!(
            found.phase,
            if previous {
                RestartPhase::PreviousRunning
            } else {
                RestartPhase::CandidateRunning
            }
        );
        assert_eq!(found.generation, claim.generation);
        assert_eq!(found.pid, Some(pid));
        assert_eq!(found.process_start, Some(birth));
        assert_eq!(look().phase, found.phase);
        fixture.assert_release(&writer, previous);
    }
}

/// Without a restart plan nothing has started: the release of before stays or comes
/// back, and nothing is pending.
#[test]
fn an_update_without_a_restart_plan_is_taken_back_whole() {
    for phase in ["staging", "prepared", "committing"] {
        let fixture = RestartFixture::new();
        let writer = fixture.writer();
        prepare_release(&writer);
        let mut journal = writer.read_journal().unwrap().unwrap();
        if phase == "staging" {
            journal.phase = Phase::Staging;
            writer.write_journal(&journal).unwrap();
        }
        if phase == "committing" {
            writer.interrupt_activation();
        }
        let settled = writer.settle_after_power_cut(false).unwrap();
        assert_eq!(settled, Settled::Finished, "{phase}");
        fixture.assert_release(&writer, true);
        assert_no_transaction_scratch(&writer);
        let again = writer.settle_after_power_cut(false).unwrap();
        assert_eq!(again, Settled::Finished);
    }
}

/// The start of Home finishes a cut update that still has its record.
#[cfg(unix)]
#[test]
fn a_cut_update_with_its_record_is_finished_or_left_for_home() {
    use crate::first_update::Finish;

    // Nothing has started: the version of before comes back, and another program
    // is installed if the cut came after the new one was put in place.
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    prepare_release(&writer);
    writer.interrupt_activation();
    drop(writer);
    let finish = crate::first_update::finish_cut_update(&fixture.data, &fixture.binary).unwrap();
    assert_eq!(
        finish,
        Finish::Done {
            other_program: true
        }
    );
    assert!(!InstallTransaction::has_pending_recovery(&fixture.binary));
    fixture.assert_release(&fixture.writer(), true);

    // Home has started: the start of Home does the rest.
    let fixture = RestartFixture::new();
    let writer = fixture.activated();
    drop(writer);
    let finish = crate::first_update::finish_cut_update(&fixture.data, &fixture.binary).unwrap();
    assert_eq!(finish, Finish::Home);
    assert!(InstallTransaction::has_pending_recovery(&fixture.binary));

    // The computer has started again, so a claimed start cannot still run.
    let fixture = RestartFixture::new();
    let writer = fixture.activated();
    writer.claim_start(false).unwrap();
    drop(writer);
    let note = serde_json::json!({
        "schema": "elastos.first-update/v1",
        "binary": fixture.binary,
        "boot": "before this start",
        "parts": false
    });
    fs::write(
        fixture.data.join("first-update.json"),
        serde_json::to_vec(&note).unwrap(),
    )
    .unwrap();
    let finish = crate::first_update::finish_cut_update(&fixture.data, &fixture.binary).unwrap();
    assert_eq!(finish, Finish::Home);
    let writer = fixture.writer();
    let now = writer.restart_record().unwrap();
    assert_eq!(
        (now.phase, now.generation.as_str()),
        (RestartPhase::CandidatePending, "")
    );
}

/// System's updater takes up its own request again when nothing has started.
#[test]
fn system_goes_on_only_for_its_own_request_before_a_start() {
    let fixture = RestartFixture::new();
    let writer = fixture.writer();
    prepare_release(&writer);
    drop(writer);
    assert!(!InstallTransaction::system_goes_on(&fixture.data, &fixture.binary).unwrap());

    let directory = fixture.data.join("update-controller");
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("active-request.json"), b"{}").unwrap();
    assert!(InstallTransaction::system_goes_on(&fixture.data, &fixture.binary).unwrap());

    let writer = fixture.writer();
    writer.prepare_restart(restart_plan()).unwrap();
    drop(writer);
    assert!(!InstallTransaction::system_goes_on(&fixture.data, &fixture.binary).unwrap());
}
