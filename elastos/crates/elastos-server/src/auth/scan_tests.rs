//! Header-only readiness, plaintext-only migration limits and named
//! refusals (#444, design §4-§5 and §11.1 U7-U11, U20).

use super::*;

const MIB: usize = 1024 * 1024;

struct Home {
    dir: tempfile::TempDir,
    principal_id: String,
    localhost_root: String,
    protection: PrincipalRootProtectionV1,
    data_key: crate::auth::RootDataKey,
}

impl Home {
    fn new(principal_id: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let protection = store_test_principal_root_protection(dir.path(), principal_id);
        let data_key = principal_root_data_key_from_protection(dir.path(), &protection).unwrap();
        Self {
            dir,
            principal_id: principal_id.to_string(),
            localhost_root: protection.localhost_root.clone(),
            protection,
            data_key,
        }
    }

    fn data_dir(&self) -> &Path {
        self.dir.path()
    }

    fn uri(&self, relative: &str) -> String {
        format!("{}/{relative}", self.localhost_root)
    }

    fn path(&self, relative: &str) -> PathBuf {
        let path = rooted_localhost_fs_path(self.data_dir(), &self.uri(relative)).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    fn envelope(&self, relative: &str, plaintext: &[u8]) -> Vec<u8> {
        encrypt_principal_root_object_bytes(
            &self.principal_id,
            &self.localhost_root,
            &self.uri(relative),
            &self.protection,
            &self.data_key,
            plaintext,
        )
        .unwrap()
    }

    fn write_envelope(&self, relative: &str, plaintext: &[u8]) -> Vec<u8> {
        let envelope = self.envelope(relative, plaintext);
        std::fs::write(self.path(relative), &envelope).unwrap();
        envelope
    }

    fn write(&self, relative: &str, bytes: &[u8]) {
        std::fs::write(self.path(relative), bytes).unwrap();
    }

    /// A sparse file of zeros: no sign of an envelope anywhere.
    fn write_zeros(&self, relative: &str, len: usize) {
        std::fs::File::create(self.path(relative))
            .unwrap()
            .set_len(len as u64)
            .unwrap();
    }

    /// A sparse file of zeros whose only sign of an envelope sits at its
    /// end, past the 64 KiB head: Damaged only once read whole.
    fn write_late_sign(&self, relative: &str, len: usize) {
        use std::io::{Seek, SeekFrom, Write};
        let sign = b"\"ciphertext\"";
        let mut file = std::fs::File::create(self.path(relative)).unwrap();
        file.set_len(len as u64).unwrap();
        file.seek(SeekFrom::Start((len - sign.len()) as u64))
            .unwrap();
        file.write_all(sign).unwrap();
    }

    fn read(&self, relative: &str) -> Vec<u8> {
        std::fs::read(self.path(relative)).unwrap()
    }

    fn open(&self, relative: &str) -> anyhow::Result<Vec<u8>> {
        read_principal_root_object(
            self.data_dir(),
            &self.principal_id,
            &self.localhost_root,
            &self.uri(relative),
            &self.path(relative),
        )
    }

    fn declarations(&self) -> Vec<PrincipalRootUpgradeDeclarationV1> {
        vec![PrincipalRootUpgradeDeclarationV1 {
            principal_id: self.principal_id.clone(),
            localhost_root: self.localhost_root.clone(),
            inventory: ["Documents", "Pictures", ".Trash"]
                .into_iter()
                .map(|folder| PrincipalRootProtectedObjectDeclarationV1::root(self.uri(folder)))
                .collect(),
        }]
    }

    fn ready(&self) -> anyhow::Result<Vec<String>> {
        verify_declared_principal_roots_ready(self.data_dir(), &self.declarations())
    }

    fn backup_dir(&self) -> PathBuf {
        self.data_dir()
            .join("backups")
            .join(format!("principal-root-upgrade-{}", now_ts()))
    }

    fn upgrade(&self, backup_dir: &Path) -> anyhow::Result<PrincipalRootUpgradeReceiptV1> {
        let declarations = self.declarations();
        migrate_declared_principal_roots_offline(self.data_dir(), backup_dir, || Ok(declarations))
    }

    fn journal_exists(&self) -> bool {
        principal_root_migration_journal_path(self.data_dir())
            .unwrap()
            .exists()
    }

    fn probes(&self) -> PrincipalRootScanProbes {
        principal_root_scan_probes(self.data_dir())
    }
}

fn probe_delta(
    before: PrincipalRootScanProbes,
    after: PrincipalRootScanProbes,
) -> PrincipalRootScanProbes {
    PrincipalRootScanProbes {
        scans: after.scans - before.scans,
        file_opens: after.file_opens - before.file_opens,
        bytes_read: after.bytes_read - before.bytes_read,
    }
}

fn header_budget(files: usize) -> u64 {
    (files * (HEAD_WINDOW_FIRST + CANONICAL_TAIL.len())) as u64
}

#[cfg(unix)]
#[test]
fn start_ready_with_100_mib_envelope_over_64_mib_total_and_1100_files() {
    let _heavy = crate::test_support::enter_heavy_test_blocking();
    let home = Home::new("person:local:scan-large-home");
    home.write_envelope("Documents/film.mov", &vec![0x11; 100 * MIB]);
    for index in 0..5 {
        home.write_envelope(&format!("Pictures/raw-{index}.dng"), &vec![0x22; 15 * MIB]);
    }
    for index in 0..1_100 {
        let folder = ["Documents/notes", "Pictures/thumbs", ".Trash"][index % 3];
        home.write_envelope(&format!("{folder}/{index:04}.txt"), b"small");
    }
    let before = home.probes();
    assert_eq!(home.ready().unwrap(), Vec::<String>::new());
    let probes = probe_delta(before, home.probes());
    assert_eq!(probes.scans, 1);
    assert_eq!(probes.file_opens, 1_106);
    // No body is read, so nothing can be decrypted: every file costs its head.
    assert!(
        probes.bytes_read <= header_budget(1_106),
        "read {} bytes",
        probes.bytes_read
    );
}

#[cfg(unix)]
#[test]
fn start_continues_with_damaged_and_names_it() {
    let home = Home::new("person:local:scan-damaged-home");
    let mut damaged = home.envelope("Documents/damaged.txt", b"damaged body");
    damaged[9] = 0xff;
    home.write("Documents/damaged.txt", &damaged);
    let other_dir = tempfile::tempdir().unwrap();
    let other = store_test_principal_root_protection(other_dir.path(), "person:local:other-key");
    let other_key = principal_root_data_key_from_protection(other_dir.path(), &other).unwrap();
    let other_key_envelope = encrypt_principal_root_object_bytes(
        &home.principal_id,
        &home.localhost_root,
        &home.uri("Documents/other-key.txt"),
        &other,
        &other_key,
        b"other key body",
    )
    .unwrap();
    home.write("Documents/other-key.txt", &other_key_envelope);
    home.write_envelope("Documents/fine.txt", b"fine");

    let notices = home.ready().unwrap();
    assert_eq!(notices.len(), 2, "{notices:?}");
    assert!(notices[0].starts_with(
        "Documents/damaged.txt does not carry the label this Home writes on encrypted files"
    ));
    assert!(notices[1].starts_with(&format!(
        "Documents/other-key.txt is labelled for key {}, but this Home's key is {}, so Home will \
         not open it.",
        other.data_key_id, home.protection.data_key_id
    )));
    assert_eq!(home.read("Documents/damaged.txt"), damaged);
    assert_eq!(home.read("Documents/other-key.txt"), other_key_envelope);
}

#[cfg(unix)]
#[test]
fn start_refuses_plaintext_with_names() {
    let home = Home::new("person:local:scan-plaintext-home");
    for name in ["a", "b", "c", "d", "e"] {
        home.write(&format!("Documents/{name}.txt"), b"legacy plaintext");
    }
    let error = home.ready().unwrap_err();
    let outcome = error
        .downcast_ref::<PrincipalRootMigrationRequiredV1>()
        .expect("start refuses with the migration-required outcome");
    let message = outcome.to_string();
    assert!(
        message.starts_with(
            "5 file(s) in protected Home folders are not encrypted, including Documents/a.txt, \
             Documents/b.txt, Documents/c.txt. Stop Home, then run: \""
        ),
        "{message}"
    );
    assert!(message.contains(&format!(
        "\" principal-root-upgrade --data-dir \"{}\" --backup-dir \"{}/backups/principal-root-upgrade-",
        home.data_dir().display(),
        home.data_dir().display()
    )));
    // The HTTP 409 body is unchanged: the names and command stay out of it.
    assert_eq!(
        serde_json::to_value(outcome).unwrap(),
        serde_json::json!({
            "schema": PRINCIPAL_ROOT_MIGRATION_REQUIRED_SCHEMA,
            "status": "migration_required",
            "code": "declared_plaintext_objects",
            "principal_id": home.principal_id,
            "localhost_root": home.localhost_root,
            "plaintext_object_count": 5,
        })
    );

    let many = Home::new("person:local:scan-seventy-home");
    for index in 0..70 {
        many.write(&format!("Documents/{index:02}.txt"), b"legacy");
    }
    let error = many.ready().unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<PrincipalRootMigrationRequiredV1>()
            .unwrap()
            .plaintext_object_count,
        70
    );

    // Markerless candidates are read whole only within the 80 MiB probe
    // cap; those read are not encrypted and start still refuses.
    let large = Home::new("person:local:scan-budget-home");
    for index in 0..6 {
        large.write_zeros(&format!("Documents/blank-{index}.bin"), 15 * MIB);
    }
    let before = large.probes();
    let error = large.ready().unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<PrincipalRootMigrationRequiredV1>()
            .unwrap()
            .plaintext_object_count,
        5
    );
    let probes = probe_delta(before, large.probes());
    assert!(
        probes.bytes_read <= MAX_PRINCIPAL_ROOT_SCAN_PROBE_BYTES + 6 * HEAD_WINDOW_MAX as u64,
        "read {} bytes",
        probes.bytes_read
    );
}

#[cfg(unix)]
#[test]
fn migration_refusals_name_the_file_before_any_write() {
    let _heavy = crate::test_support::enter_heavy_test_blocking();
    let assert_untouched = |home: &Home, backup_dir: &Path| {
        assert!(!home.journal_exists());
        assert!(!backup_dir.exists());
    };

    let home = Home::new("person:local:scan-p2-home");
    home.write_zeros("Documents/big.bin", 17 * MIB);
    let backup_dir = home.backup_dir();
    let message = home.upgrade(&backup_dir).unwrap_err().to_string();
    assert!(
        message.starts_with(
            "Documents/big.bin is not encrypted and is 17 MiB. Home encrypts existing files of \
             up to 16 MiB in place. Move it out of "
        ),
        "{message}"
    );
    assert!(message.ends_with(
        " and try again; once Home is running, upload it again in Library, which encrypts files \
         of up to 100 MiB."
    ));
    assert_untouched(&home, &backup_dir);
    assert_eq!(
        std::fs::metadata(home.path("Documents/big.bin"))
            .unwrap()
            .len(),
        17 * MIB as u64
    );

    let home = Home::new("person:local:scan-p3-home");
    for index in 0..5 {
        home.write_zeros(&format!("Documents/part-{index}.bin"), 15 * MIB);
    }
    let backup_dir = home.backup_dir();
    assert_eq!(
        home.upgrade(&backup_dir).unwrap_err().to_string(),
        "Unencrypted files in protected Home folders add up to more than 64 MiB (reached at \
         Documents/part-4.bin); Home encrypts up to 64 MiB in one run. Move some of them out of \
         their folders and try again; then move them back and try again."
    );
    assert_untouched(&home, &backup_dir);

    let home = Home::new("person:local:scan-p4-home");
    for index in 0..65 {
        home.write(&format!("Documents/{index:02}.txt"), b"legacy");
    }
    let backup_dir = home.backup_dir();
    assert_eq!(
        home.upgrade(&backup_dir).unwrap_err().to_string(),
        "65 files in protected Home folders are not encrypted (first: Documents/00.txt); Home \
         encrypts up to 64 in one run. Move some of them out of their folders and try again; \
         then move them back and try again."
    );
    assert_untouched(&home, &backup_dir);
    assert_eq!(home.read("Documents/00.txt"), b"legacy");

    // Envelopes count toward no limit.
    let home = Home::new("person:local:scan-mixed-home");
    home.write_envelope("Documents/film.mov", &vec![0x33; 100 * MIB]);
    for index in 0..10 {
        home.write(
            &format!("Pictures/{index}.txt"),
            format!("legacy {index}").as_bytes(),
        );
    }
    let receipt = home.upgrade(&home.backup_dir()).unwrap();
    assert_eq!(receipt.status, "migrated");
    assert_eq!(receipt.object_count, 10);
    for index in 0..10 {
        assert_eq!(
            home.open(&format!("Pictures/{index}.txt")).unwrap(),
            format!("legacy {index}").as_bytes()
        );
    }
    assert_eq!(home.ready().unwrap(), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn damaged_envelope_never_selected_or_rewrapped() {
    let home = Home::new("person:local:scan-never-rewrap-home");
    let mut damaged = home.envelope("Documents/damaged.txt", b"damaged body");
    damaged[9] = 0xff;
    home.write("Documents/damaged.txt", &damaged);
    home.write("Documents/legacy.txt", b"legacy plaintext");
    let receipt = home.upgrade(&home.backup_dir()).unwrap();
    assert_eq!(receipt.object_count, 1);
    assert_eq!(receipt.notices.len(), 1);
    assert!(receipt.notices[0].starts_with("Documents/damaged.txt does not carry the label"));
    assert_eq!(home.read("Documents/damaged.txt"), damaged);
    assert_eq!(
        home.open("Documents/legacy.txt").unwrap(),
        b"legacy plaintext"
    );

    // A selected file swapped for damaged bytes after preflight is refused
    // by prepare, before anything is written.
    let home = Home::new("person:local:scan-swap-home");
    home.write("Documents/legacy.txt", b"legacy plaintext");
    let mut swapped = home.envelope("Documents/legacy.txt", b"legacy plaintext");
    swapped[9] = 0xff;
    inject_principal_root_prepare_swap(
        home.data_dir(),
        &home.uri("Documents/legacy.txt"),
        swapped.clone(),
    );
    let backup_dir = home.backup_dir();
    assert_eq!(
        home.upgrade(&backup_dir).unwrap_err().to_string(),
        "Documents/legacy.txt changed while Home was preparing to encrypt it. Nothing was \
         changed; try again."
    );
    assert!(!home.journal_exists());
    assert!(!backup_dir.join("root-000").exists());
    assert_eq!(home.read("Documents/legacy.txt"), swapped);
}

#[cfg(unix)]
#[test]
fn plaintext_classified_fragment_is_wrapped_byte_exact() {
    let home = Home::new("person:local:scan-fragment-home");
    let canonical = home.envelope("Documents/fragment.bin", b"fragment source");
    let mut fragment = canonical[..44].to_vec();
    fragment[0] = b'[';
    fragment[1] = b'\r';
    fragment[2] = b'\t';
    home.write("Documents/fragment.bin", &fragment);
    let mut header = home.envelope("Documents/header.txt", b"header body");
    header[9] = 0xff;
    home.write("Documents/header.txt", &header);
    let mut nonce = home.envelope("Documents/nonce.txt", b"nonce body");
    let nonce_at = memchr::memmem::find(&nonce, b"\"nonce\": \"").unwrap() + 10;
    nonce[nonce_at] = if nonce[nonce_at] == b'A' { b'B' } else { b'A' };
    home.write("Documents/nonce.txt", &nonce);

    // At start: the fragment is plaintext, the 0xff header is damaged, the
    // changed nonce keeps its label and is an envelope.
    let error = home.ready().unwrap_err();
    let outcome = error
        .downcast_ref::<PrincipalRootMigrationRequiredV1>()
        .unwrap();
    assert_eq!(outcome.plaintext_object_count, 1);
    assert_eq!(outcome.examples, vec!["Documents/fragment.bin".to_string()]);

    let backup_dir = home.backup_dir();
    let receipt = home.upgrade(&backup_dir).unwrap();
    assert_eq!(receipt.object_count, 1);
    assert_eq!(receipt.notices.len(), 1);
    assert!(receipt.notices[0].starts_with("Documents/header.txt "));
    assert_eq!(home.open("Documents/fragment.bin").unwrap(), fragment);
    assert_eq!(home.read("Documents/header.txt"), header);
    assert_eq!(home.read("Documents/nonce.txt"), nonce);
    let message = home.open("Documents/nonce.txt").unwrap_err().to_string();
    assert!(
        message.contains("Documents/nonce.txt is damaged: its contents failed the integrity check")
    );

    // The rollback copy goes only after the active object and the copy pass
    // the full check.
    let notices = home.ready().unwrap();
    assert_eq!(notices.len(), 1);
    let binary = home.data_dir().join("elastos");
    let writer = crate::install_transaction::InstallationGuard::acquire(home.data_dir()).unwrap();
    let removed = finalize_declared_principal_root_migrations(
        home.data_dir(),
        &home.declarations(),
        &binary,
        &writer,
    )
    .unwrap();
    assert!(removed >= 1, "removed {removed}");
    assert_eq!(home.open("Documents/fragment.bin").unwrap(), fragment);
}

#[cfg(unix)]
#[test]
fn damaged_candidates_do_not_spend_the_plaintext_budget() {
    let home = Home::new("person:local:scan-damaged-budget-home");
    for index in 0..5 {
        home.write_late_sign(&format!("Documents/a-late-sign-{index}.bin"), 13 * MIB);
    }
    let plaintext = vec![b'p'; 6 * MIB];
    home.write("Documents/z-plain.bin", &plaintext);

    // Start names the one unencrypted file, not the damaged ones.
    let error = home.ready().unwrap_err();
    let outcome = error
        .downcast_ref::<PrincipalRootMigrationRequiredV1>()
        .expect("start refuses with the migration-required outcome");
    assert_eq!(outcome.plaintext_object_count, 1);
    assert_eq!(outcome.examples, vec!["Documents/z-plain.bin".to_string()]);

    // 65 MiB of damaged candidates, past the old 64 MiB readiness budget,
    // neither hide the plaintext file nor turn into a false P3.
    let receipt = home.upgrade(&home.backup_dir()).unwrap();
    assert_eq!(receipt.object_count, 1);
    assert_eq!(receipt.notices.len(), 5);
    assert_eq!(home.open("Documents/z-plain.bin").unwrap(), plaintext);
    assert_eq!(home.ready().unwrap().len(), 5);
}

#[cfg(unix)]
#[test]
fn probe_cap_names_unread_candidates_and_start_continues() {
    let home = Home::new("person:local:scan-probe-cap-home");
    for index in 0..8 {
        home.write_late_sign(&format!("Documents/a-late-sign-{index}.bin"), 15 * MIB);
    }
    // A genuine unencrypted file that the cap leaves unread.
    let plaintext = vec![b'p'; 6 * MIB];
    home.write("Documents/z-plain.bin", &plaintext);

    let before = home.probes();
    let notices = home.ready().expect("start continues past the probe cap");
    let probes = probe_delta(before, home.probes());
    assert!(
        probes.bytes_read <= MAX_PRINCIPAL_ROOT_SCAN_PROBE_BYTES + 9 * HEAD_WINDOW_MAX as u64,
        "read {} bytes",
        probes.bytes_read
    );
    assert_eq!(notices.len(), 9, "{notices:?}");
    for (index, notice) in notices.iter().take(5).enumerate() {
        assert!(
            notice.starts_with(&format!(
                "Documents/a-late-sign-{index}.bin does not carry the label"
            )),
            "{notice}"
        );
    }
    for (index, notice) in notices.iter().enumerate().skip(5).take(3) {
        assert!(
            notice.starts_with(&format!(
                "Documents/a-late-sign-{index}.bin could not be checked in this pass"
            )),
            "{notice}"
        );
    }
    assert!(
        notices[8].starts_with("Documents/z-plain.bin could not be checked in this pass"),
        "{}",
        notices[8]
    );
    assert!(
        notices[8].contains(
            "Home will not encrypt, change or delete it until it is checked. Move the other \
             files listed with it out of their folders, or move it out of "
        ),
        "{}",
        notices[8]
    );

    // Recovery does not count it as encrypted, and lists it.
    let inspection = inspect_declarative_principal_root_protection(
        home.data_dir(),
        &home.principal_id,
        &home.localhost_root,
        &home.declarations()[0].inventory,
    )
    .unwrap();
    assert_eq!(inspection.encrypted_object_count, 0);
    assert_eq!(inspection.notices.len(), 9);
    assert_eq!(
        inspection.notices[8].damage,
        PrincipalRootObjectDamage::Unchecked
    );

    // The upgrade selects nothing it could not check and changes nothing.
    let receipt = home.upgrade(&home.backup_dir()).unwrap();
    assert_eq!(receipt.object_count, 0);
    assert_eq!(receipt.notices.len(), 9);
    assert_eq!(home.read("Documents/z-plain.bin"), plaintext);
}

#[cfg(unix)]
#[test]
fn linked_declared_folder_is_refused_by_name() {
    let elsewhere = tempfile::tempdir().unwrap();

    // A declared folder that is a link.
    let home = Home::new("person:local:scan-linked-declaration-home");
    let documents = home.path("Documents");
    std::os::unix::fs::symlink(elsewhere.path(), &documents).unwrap();
    assert_eq!(
        home.ready().unwrap_err().to_string(),
        "Documents is a link. Protected Home folders hold only regular files and folders. \
         Move it out of your Home's data folder, then try again."
    );

    // A link above an exact declaration.
    let home = Home::new("person:local:scan-linked-ancestor-home");
    let notes = home.path("Documents/notes");
    std::os::unix::fs::symlink(elsewhere.path(), &notes).unwrap();
    let declarations = vec![PrincipalRootUpgradeDeclarationV1 {
        principal_id: home.principal_id.clone(),
        localhost_root: home.localhost_root.clone(),
        inventory: vec![PrincipalRootProtectedObjectDeclarationV1::exact(
            home.uri("Documents/notes/a.txt"),
        )],
    }];
    assert_eq!(
        verify_declared_principal_roots_ready(home.data_dir(), &declarations)
            .unwrap_err()
            .to_string(),
        "Documents/notes is a link. Protected Home folders hold only regular files and \
         folders. Move it out of your Home's data folder, then try again."
    );
}

#[cfg(unix)]
#[test]
fn names_with_line_breaks_or_bidi_render_on_one_line() {
    // A damaged file whose name would forge a second `Error:` line.
    let home = Home::new("person:local:scan-escaped-notice-home");
    let name = "Documents/evil\nError: forged\u{202e}txt.bin";
    let mut damaged = home.envelope(name, b"damaged body");
    damaged[9] = 0xff;
    home.write(name, &damaged);
    let notices = home.ready().unwrap();
    assert_eq!(notices.len(), 1);
    assert!(
        notices[0].starts_with(
            "Documents/evil\\u{a}Error: forged\\u{202e}txt.bin does not carry the label"
        ),
        "{}",
        notices[0]
    );
    assert!(!notices[0].contains(['\n', '\u{202e}']), "{}", notices[0]);

    // A link inside a folder whose name carries the same characters: the
    // refusal names both on one line.
    let home = Home::new("person:local:scan-escaped-refusal-home");
    let folder = home.path("Documents/x\u{2066}\nError: y/link");
    std::os::unix::fs::symlink("/", &folder).unwrap();
    let message = home.ready().unwrap_err().to_string();
    assert!(!message.contains(['\n', '\u{2066}']), "{message}");
    assert!(
        message.starts_with("Documents/x\\u{2066}\\u{a}Error: y/link is a link."),
        "{message}"
    );
    assert!(
        message.ends_with("Move it out of your Home's data folder, then try again."),
        "{message}"
    );
}

/// #449: the writer's depth rule refuses exactly what the start walk refuses,
/// and names the path on one line.
#[cfg(unix)]
#[test]
fn writer_depth_rule_matches_the_start_walk() {
    let home = Home::new("person:local:scan-writer-depth-home");
    let inventory = home.declarations().remove(0).inventory;
    let refusal = |relative: &str, folder: bool| {
        refuse_principal_root_depth_breach(
            &home.localhost_root,
            &inventory,
            &home.uri(relative),
            folder,
        )
    };
    let mut deepest = String::from("Documents");
    for level in 1..=15 {
        deepest.push_str(&format!("/{level}"));
    }

    // 15 folders below Documents and a file in the last: both pass.
    refusal(&deepest, true).unwrap();
    refusal(&format!("{deepest}/a.txt"), false).unwrap();
    home.write_envelope(&format!("{deepest}/a.txt"), b"deep");
    assert!(home.ready().unwrap().is_empty());

    // A 16th folder, or a file that needs one: both refused, as the walk
    // refuses the folder. The name is shown on one line.
    let too_deep = format!("{deepest}/x\nError: y");
    assert_eq!(
        refusal(&too_deep, true).unwrap_err().to_string(),
        format!(
            "{deepest}/x\\u{{a}}Error: y was not saved: it would be more than 16 folders deep in \
             Documents, and Home does not start with folders that deep. Save it fewer folders \
             down."
        )
    );
    assert!(refusal(&format!("{too_deep}/a.txt"), false).is_err());
    std::fs::create_dir(home.path(&too_deep)).unwrap();
    assert!(home
        .ready()
        .unwrap_err()
        .to_string()
        .contains("is more than 16 folders deep."));

    // Outside every declared root nothing is refused.
    let outside = deepest.replacen("Documents", "Elsewhere", 1);
    refusal(&format!("{outside}/16/17"), true).unwrap();
}

#[test]
fn a_missing_device_key_refuses_readiness_and_stays_absent() {
    let data_dir = tempfile::tempdir().unwrap();
    append_audit_event(
        data_dir.path(),
        elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: "audit:missing-device-key".to_string(),
            event_type: "test.audit".to_string(),
            principal_id: Some("person:local:test".to_string()),
            proof_binding_id: None,
            session_id: Some("session:test".to_string()),
            challenge_id: None,
            capsule_id: Some("system".to_string()),
            result: "allowed".to_string(),
            reason: "signed chain".to_string(),
            occurred_at: 1,
            signer_did: None,
            signature: None,
        },
    )
    .unwrap();
    let activation_path = super::audit_chain_activation_path(data_dir.path()).unwrap();
    assert!(activation_path.is_file());
    let auth_path = auth_state_path(data_dir.path()).unwrap();
    let auth_bytes = std::fs::read(&auth_path).unwrap();
    let activation_bytes = std::fs::read(&activation_path).unwrap();
    let key_path = elastos_identity::device_key_path(data_dir.path());
    std::fs::remove_file(&key_path).unwrap();

    let err = verify_auth_audit_chain_ready(data_dir.path()).unwrap_err();
    let text = format!("{err:#}");
    assert!(
        text.contains("identity device.key is missing"),
        "readiness refused with {text}"
    );
    assert!(!key_path.exists());
    assert_eq!(std::fs::read(&auth_path).unwrap(), auth_bytes);
    assert_eq!(std::fs::read(&activation_path).unwrap(), activation_bytes);
}

#[test]
fn a_fresh_root_with_no_key_and_no_activation_is_ready() {
    let data_dir = tempfile::tempdir().unwrap();
    verify_auth_audit_chain_ready(data_dir.path()).unwrap();
    assert!(!elastos_identity::device_key_path(data_dir.path()).exists());
}

/// Power goes at every moment of a first save and of a later one. Home starts
/// after each, and the name holds the old text, the new text or nothing.
#[cfg(unix)]
#[test]
fn a_stop_during_any_save_never_keeps_home_from_starting() {
    use elastos_common::durable_file::stop_after;
    let home = Home::new("person:local:scan-power-cut");
    let write = if_absent_writer(&home);
    for (relative, old) in [
        ("Documents/first.txt", None),
        ("Documents/later.txt", Some(&b"old"[..])),
    ] {
        for steps in 0.. {
            assert!(steps < 20, "the save has no place to stop it");
            if let Some(old) = old {
                home.write_envelope(relative, old);
            } else {
                let _ = std::fs::remove_file(home.path(relative));
            }
            let done = stop_after(steps, || write(relative, b"new", old.is_none()));
            home.ready().unwrap();
            let present = home.path(relative).exists();
            let now = present.then(|| home.open(relative).unwrap());
            if let Some(done) = done {
                done.unwrap();
                assert!(steps >= 4);
                assert_eq!(now.unwrap(), b"new");
                break;
            }
            assert!(now.as_deref() == old || now.as_deref() == Some(b"new"));
        }
    }
}

/// The real save: a first one with `create_only`, a later one that replaces.
#[cfg(unix)]
fn if_absent_writer(home: &Home) -> impl Fn(&str, &[u8], bool) -> anyhow::Result<()> + '_ {
    |relative, bytes, first| {
        let (uri, path) = (home.uri(relative), home.path(relative));
        let (data, person) = (home.data_dir(), home.principal_id.as_str());
        if first {
            return write_principal_root_object_if_revision(
                data,
                person,
                &home.localhost_root,
                &uri,
                &path,
                bytes,
                PrincipalRootObjectPrecondition::Absent,
            );
        }
        write_principal_root_object(data, person, &home.localhost_root, &uri, &path, bytes)
    }
}

/// A protection run that stopped after its files were replaced. `phase` is what
/// its journal had reached.
#[cfg(unix)]
fn stopped_protection_run(
    phase: PrincipalRootMigrationJournalPhaseV1,
) -> (Home, PrincipalRootMigrationJournalV1) {
    let home = Home::new("person:local:scan-cut-receipt");
    home.write("Documents/note.txt", b"old text");
    let fault = PrincipalRootMigrationTestFault::CrashAfterCommit(0);
    inject_principal_root_migration_test_fault(home.data_dir(), fault);
    // One root's run on its own: the command around it would take the
    // stopped run back at once, as no stopped program can.
    let mode = PrincipalRootScanMode::Plan;
    let declarations = home.declarations();
    let preflight = preflight_declared_principal_root_upgrade(home.data_dir(), &declarations, mode);
    let plan = preflight.unwrap().plans.remove(0);
    let digest = sha256_label(&serde_json::to_vec_pretty(&plan).unwrap());
    let backup = home.backup_dir();
    create_owner_only_dir(backup.parent().unwrap()).unwrap();
    migrate_principal_root_objects_plan_locked(home.data_dir(), &plan, &digest, &backup)
        .unwrap_err();
    let path = principal_root_migration_journal_path(home.data_dir()).unwrap();
    let mut journal: PrincipalRootMigrationJournalV1 =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    journal.phase = phase;
    write_principal_root_migration_journal(home.data_dir(), &journal).unwrap();
    (home, journal)
}

/// The installer asks this before it replaces Runtime. Before, it met the
/// stopped run only afterwards and left Home between two versions.
#[cfg(unix)]
#[test]
fn the_installer_settles_a_stopped_protection_run_before_it_replaces_anything() {
    use crate::api::auth_gateway::verify_roots_can_be_protected;
    use PrincipalRootMigrationJournalPhaseV1::{Committed, Committing};
    for phase in [Committing, Committed] {
        let (home, _) = stopped_protection_run(phase);
        assert!(home.ready().is_err() && home.journal_exists());
        // A running Home keeps its files; the installer is refused then.
        let data = home.data_dir();
        let running = crate::host_lock::acquire_host_process_lock(data, "gateway", "test").unwrap();
        verify_roots_can_be_protected(data).unwrap_err();
        assert!(home.journal_exists());
        drop(running);
        verify_roots_can_be_protected(data).unwrap();
        assert!(!home.journal_exists());
        // The step after the replacement now has nothing in its way.
        home.upgrade(&data.join("backups/principal-root-upgrade-next"))
            .unwrap();
        home.ready().unwrap();
        assert_eq!(home.open("Documents/note.txt").unwrap(), b"old text");
    }
}

/// The step after the replacement needs the folder of the kept runs. If it
/// cannot be read, the installer says so while nothing is replaced yet.
#[cfg(unix)]
#[test]
fn the_installer_stops_before_it_replaces_anything_beside_an_unreadable_run_folder() {
    use crate::api::auth_gateway::verify_roots_can_be_protected;
    let home = Home::new("person:local:scan-run-folder");
    home.write("Documents/note.txt", b"old text");
    let folder = principal_root_migration_cleanup_dir(home.data_dir()).unwrap();
    std::fs::write(&folder, b"a file in its place").unwrap();
    let error = verify_roots_can_be_protected(home.data_dir()).unwrap_err();
    assert!(
        error.to_string().contains("kept protection runs"),
        "{error}"
    );
    std::fs::remove_file(&folder).unwrap();
    verify_roots_can_be_protected(home.data_dir()).unwrap();
}

/// A stop while the receipt of a finished protection run is written, in this
/// version and in an older one that wrote it in place. The next run finishes.
#[cfg(unix)]
#[test]
fn a_cut_receipt_never_blocks_the_next_protection_run() {
    use elastos_common::durable_file::stop_after;
    let stopped_run = || stopped_protection_run(PrincipalRootMigrationJournalPhaseV1::Committed);
    let again = |home: &Home| home.data_dir().join("backups/principal-root-upgrade-again");
    let finish = |home: &Home, what: &str| {
        assert!(home.journal_exists(), "{what}");
        let error = home.upgrade(&again(home)).unwrap_err().to_string();
        assert!(
            error.starts_with("recovered an incomplete"),
            "{what}: {error}"
        );
        home.ready().unwrap();
        assert_eq!(home.open("Documents/note.txt").unwrap(), b"old text");
    };
    for steps in 0.. {
        assert!(steps < 20, "the receipt has no place to stop it");
        let (home, _) = stopped_run();
        if stop_after(steps, || home.upgrade(&again(&home))).is_some() {
            assert!(steps >= 4);
            break;
        }
        finish(&home, &format!("step {steps}"));
    }
    for part in [0, 1, 40] {
        let (home, journal) = stopped_run();
        let receipt = principal_root_migration_receipt_from_journal(&journal);
        let whole = serde_json::to_vec_pretty(&receipt).unwrap();
        let path = journal
            .backup_dir
            .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE);
        write_owner_only_new_file(&path, &whole[..part]).unwrap();
        finish(&home, &format!("{part} bytes"));
        assert_eq!(std::fs::read(&path).unwrap(), whole);
    }
    // Another file in its place is no cut receipt.
    let (home, journal) = stopped_run();
    let path = journal
        .backup_dir
        .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE);
    write_owner_only_new_file(&path, b"something else").unwrap();
    let error = home.upgrade(&again(&home)).unwrap_err().to_string();
    assert!(error.contains("receipt changed unexpectedly"), "{error}");
}

/// A Recovery Kit brings the protection to a Home that has none yet. An empty
/// file of an older version does not stop it; one byte that is not protected does.
#[cfg(unix)]
#[test]
fn an_empty_old_file_does_not_stop_the_import_of_a_recovery_kit() {
    let kit = Home::new("person:local:scan-import");
    let new = tempfile::tempdir().unwrap();
    store_test_human_principal(new.path(), &kit.principal_id);
    let path = rooted_localhost_fs_path(new.path(), &kit.uri("Documents/cut.txt")).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let import = || {
        begin_declarative_principal_root_protection_activation_with_candidate(
            new.path(),
            &kit.protection,
            PrincipalKind::Human,
            &kit.data_key,
            &kit.declarations()[0].inventory,
        )
        .map(drop)
    };
    std::fs::write(&path, b"").unwrap();
    import().unwrap();
    std::fs::write(&path, b"x").unwrap();
    assert!(import()
        .unwrap_err()
        .is::<PrincipalRootMigrationRequiredV1>());
}

/// An older version could leave an empty file under the real name.
#[cfg(unix)]
#[test]
fn an_empty_file_of_an_older_version_is_named_and_home_starts() {
    let home = Home::new("person:local:scan-empty-file");
    home.write("Documents/cut.txt", b"");
    let notices = home.ready().unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(
        notices[0],
        "Documents/cut.txt is empty. Home may have been stopped while it was saved. Save it \
         again, or move it out of your Home's data folder to clear this notice."
    );
    // One byte is something to protect, and a start still refuses that.
    home.write("Documents/note.txt", b"x");
    let error = home.ready().unwrap_err();
    let outcome = error
        .downcast_ref::<PrincipalRootMigrationRequiredV1>()
        .unwrap();
    assert_eq!(outcome.examples, vec!["Documents/note.txt".to_string()]);
    // The upgrade seals both.
    assert_eq!(home.upgrade(&home.backup_dir()).unwrap().object_count, 2);
    assert_eq!(home.open("Documents/cut.txt").unwrap(), b"");
    assert!(home.ready().unwrap().is_empty());
}

/// A Home with a passphrase loses power at every step while it first protects
/// an owner's files, and again at every step while it finishes that.
#[cfg(all(unix, feature = "passphrase-unlock"))]
mod stopped_with_a_passphrase {
    use super::super::reads::begin_declarative_principal_root_protection_activation_migrating_plaintext;
    use super::super::*;
    use crate::gateway_cmd::{verify_ready_after_prepare, verify_ready_at_start};
    use crate::HomeKeyVault;
    use elastos_common::durable_file::stop_after;
    use zeroize::Zeroizing;

    const OWNER: &str = "person:local:stopped-with-a-passphrase";
    const FILES: [(&str, &[u8]); 2] = [("a.txt", b"the first text"), ("b.txt", b"the second")];

    fn unprotected_home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        crate::auth::archive_custody::unlock_fixture(home.path());
        store_test_human_principal(home.path(), OWNER);
        for (name, text) in FILES {
            let path = file(home.path(), name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        home
    }

    /// The operator's command: it finishes, and then it unlocks.
    fn unlock(dir: &Path) -> anyhow::Result<()> {
        let phrase = Zeroizing::new("test Home passphrase".to_owned());
        HomeKeyVault::finish_stopped_protection(dir, phrase, None)?;
        HomeKeyVault::unlock_for_test(dir)
    }

    fn uri(name: &str) -> String {
        format!("{}/Documents/{name}", principal_localhost_root(OWNER))
    }

    fn file(dir: &Path, name: &str) -> PathBuf {
        rooted_localhost_fs_path(dir, &uri(name)).unwrap()
    }

    /// As Home does it: choose the files, store the protection, protect them.
    fn protect(dir: &Path) -> anyhow::Result<()> {
        let root = principal_localhost_root(OWNER);
        let inventory =
            crate::api::auth_gateway::principal_root_protected_object_inventory(dir, &root);
        let start = || {
            begin_declarative_principal_root_protection_activation_migrating_plaintext(
                dir, OWNER, &root, &inventory,
            )
        };
        let mut started = start()?;
        if load_principal_root_protection(dir, OWNER, &root)?.is_none() {
            // The test's own store takes the lock that Home holds here.
            drop(started);
            store_test_principal_root_protection(dir, OWNER);
            started = start()?;
        }
        if !started.plaintext_objects.is_empty() {
            migrate_principal_root_plaintext_objects_under_activation(
                &started.guard,
                dir,
                OWNER,
                &root,
                started.plaintext_objects,
            )?;
        }
        Ok(())
    }

    /// The names an owner sees, without second files that a stop left.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(file(dir, "x").parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| !name.starts_with('.'))
            .collect();
        names.sort();
        names
    }

    fn bytes(dir: &Path) -> Vec<Option<Vec<u8>>> {
        let journal = principal_root_migration_journal_path(dir).unwrap();
        let files = FILES.map(|(name, _)| file(dir, name));
        files
            .iter()
            .chain([&journal])
            .map(|path| std::fs::read(path).ok())
            .collect()
    }

    fn assert_protected(dir: &Path, what: &str) {
        for (name, text) in FILES {
            let path = file(dir, name);
            assert_ne!(std::fs::read(&path).unwrap(), text, "{what}: {name}");
            let root = principal_localhost_root(OWNER);
            let read = read_principal_root_object(dir, OWNER, &root, &uri(name), &path).unwrap();
            assert_eq!(read, text, "{what}: {name}");
        }
        assert_eq!(names(dir), FILES.map(|(name, _)| name), "{what}");
        assert!(!reads::protection_was_stopped(dir).unwrap(), "{what}");
    }

    #[test]
    fn every_stop_ends_with_every_file_protected_once() {
        for steps in 0.. {
            assert!(steps < 200, "the run has no end");
            let home = unprotected_home();
            let dir = &home.path().canonicalize().unwrap();
            let done = stop_after(steps, || protect(dir));
            HomeKeyVault::lock(dir);
            verify_ready_after_prepare(dir).unwrap_or_else(|error| panic!("{steps}: {error:#}"));
            let before = bytes(dir);
            let wrong = Zeroizing::new("another passphrase".to_owned());
            HomeKeyVault::unlock_with_kek(dir, wrong).unwrap_err();
            assert_eq!(bytes(dir), before, "{steps}");
            if steps % 6 == 0 {
                for again in 0.. {
                    assert!(again < 200, "the finish has no end");
                    let opened = stop_after(again, || unlock(dir));
                    if let Some(opened) = opened {
                        opened.unwrap();
                        break;
                    }
                    assert!(!HomeKeyVault::is_unlocked(dir), "{steps}/{again}");
                    verify_ready_after_prepare(dir)
                        .unwrap_or_else(|error| panic!("{steps}/{again}: {error:#}"));
                }
            } else {
                // The way of the page: a candidate that nobody else can use yet.
                let phrase = Zeroizing::new("test Home passphrase".to_owned());
                HomeKeyVault::wallet_candidate(dir, phrase, &|| Ok(())).unwrap();
                assert!(!HomeKeyVault::is_unlocked(dir));
                HomeKeyVault::unlock_for_test(dir).unwrap();
            }
            let root = principal_localhost_root(OWNER);
            if load_principal_root_protection(dir, OWNER, &root)
                .unwrap()
                .is_none()
            {
                // It stopped before there was any protection to finish.
                assert_eq!(names(dir), FILES.map(|(name, _)| name));
                protect(dir).unwrap();
            }
            assert_protected(dir, &format!("step {steps}"));
            HomeKeyVault::lock(dir);
            verify_ready_after_prepare(dir).unwrap();
            if let Some(done) = done {
                done.unwrap();
                assert!(steps > 20, "{steps}");
                break;
            }
        }
    }

    /// The owner reads one sentence, and only while it is true. The installer
    /// says the same and changes nothing.
    #[test]
    fn a_locked_home_says_that_it_will_finish() {
        let home = unprotected_home();
        let dir = &home.path().canonicalize().unwrap();
        let said = || {
            crate::api::home_lock_gateway::home_lock_status(dir)
                .unwrap()
                .protection_stopped
        };
        // Steps enough to store the protection and to write the journal.
        assert!(stop_after(12, || protect(dir)).is_none());
        assert_eq!(said(), None, "an open Home has nothing to wait for");
        HomeKeyVault::lock(dir);
        assert_eq!(said().as_deref(), Some(reads::FINISHES_ON_UNLOCK));
        let notices =
            crate::api::auth_gateway::verify_configured_principal_roots_ready(dir).unwrap();
        assert_eq!(notices, [reads::FINISHES_ON_UNLOCK]);
        let before = bytes(dir);
        let refused = crate::api::auth_gateway::verify_roots_can_be_protected(dir).unwrap_err();
        assert_eq!(refused.to_string(), reads::FINISHES_ON_UNLOCK);
        assert_eq!(bytes(dir), before);
        unlock(dir).unwrap();
        HomeKeyVault::lock(dir);
        assert_eq!(said(), None);
    }

    /// The person went away: nothing on the disk changes, and the next unlock
    /// finishes.
    #[test]
    fn a_cancelled_unlock_leaves_the_stopped_run_as_it_is() {
        let home = unprotected_home();
        let dir = &home.path().canonicalize().unwrap();
        assert!(stop_after(12, || protect(dir)).is_none());
        HomeKeyVault::lock(dir);
        let before = bytes(dir);
        let go_on = || anyhow::bail!("Home unlock was cancelled");
        let error = crate::api::auth_gateway::finish_stopped_protection(dir, &go_on).unwrap_err();
        assert_eq!(error.to_string(), "Home unlock was cancelled");
        let cancelled = crate::home_key_custody::CancellationFlag::new();
        cancelled.cancel();
        let phrase = Zeroizing::new("test Home passphrase".to_owned());
        HomeKeyVault::finish_stopped_protection(dir, phrase, Some(&cancelled)).unwrap_err();
        assert_eq!(bytes(dir), before);
        assert!(reads::protection_was_stopped(dir).unwrap());
        unlock(dir).unwrap();
        assert_protected(dir, "after a cancelled unlock");
    }

    /// The person goes away at any later moment: Home stays locked, and the
    /// next unlock finishes.
    #[test]
    fn an_unlock_can_be_cancelled_before_each_of_its_steps() {
        for asked in 0.. {
            assert!(asked < 50, "the unlock has no end");
            let home = unprotected_home();
            let dir = &home.path().canonicalize().unwrap();
            assert!(stop_after(12, || protect(dir)).is_none());
            HomeKeyVault::lock(dir);
            let answers = std::cell::Cell::new(asked);
            let go_on = || {
                anyhow::ensure!(answers.get() > 0, "Home unlock was cancelled");
                answers.set(answers.get() - 1);
                Ok(())
            };
            let phrase = Zeroizing::new("test Home passphrase".to_owned());
            let opened = HomeKeyVault::wallet_candidate(dir, phrase, &go_on);
            assert!(!HomeKeyVault::is_unlocked(dir), "{asked}");
            if opened.is_ok() {
                // Around the key calculation, and then before the note, the
                // journal, the copies, the one root and the end.
                assert_eq!(asked, 7);
                HomeKeyVault::unlock_for_test(dir).unwrap();
                assert_protected(dir, "nobody cancelled");
                break;
            }
            assert!(reads::protection_was_stopped(dir).unwrap(), "{asked}");
            verify_ready_after_prepare(dir).unwrap_or_else(|error| panic!("{asked}: {error:#}"));
            unlock(dir).unwrap();
            assert_protected(dir, &format!("cancelled after {asked}"));
        }
    }

    /// On a full disk a stopped run is finished in the room that Home kept, and so
    /// is a file that somebody put there. A wrong passphrase and a key that nobody
    /// typed leave the room to the person who comes.
    #[test]
    fn a_full_disk_lets_a_typed_passphrase_finish_what_waited() {
        use crate::home_key_custody::HomeKekBackend as _;
        for stopped in [true, false] {
            let home = unprotected_home();
            let dir = &home.path().canonicalize().unwrap();
            if stopped {
                assert!(stop_after(12, || protect(dir)).is_none());
            } else {
                protect(dir).unwrap();
            }
            HomeKeyVault::lock(dir);
            if !stopped {
                std::fs::write(file(dir, "photo.jpg"), b"a picture").unwrap();
            }
            let reserve = crate::disk_reserve::tests::kept(dir);
            let _full = crate::install_transaction::tests::hold_available_bytes(dir, 0);
            let typed = |phrase: &str| {
                let phrase = Zeroizing::new(phrase.to_owned());
                HomeKeyVault::wallet_candidate(dir, phrase, &|| Ok(()))
            };
            assert!(typed("another passphrase").is_err(), "{stopped}");
            assert!(reserve.exists(), "{stopped}");
            typed("test Home passphrase").unwrap();
            assert!(!reserve.exists(), "{stopped}");
        }

        let home = unprotected_home();
        let dir = &home.path().canonicalize().unwrap();
        assert!(stop_after(12, || protect(dir)).is_none());
        HomeKeyVault::lock(dir);
        let reserve = crate::disk_reserve::tests::kept(dir);
        let _full = crate::install_transaction::tests::hold_available_bytes(dir, 0);
        let salt = crate::auth::recovery_archive_custody::rewrap_file(dir)
            .unwrap()
            .salt;
        let phrase = Zeroizing::new("test Home passphrase".to_owned());
        let key = phrase.derive_passphrase_kek(&salt).unwrap();
        HomeKeyVault::wallet_candidate(dir, key, &|| Ok(())).unwrap();
        assert!(!reads::protection_was_stopped(dir).unwrap());
        assert!(reserve.exists(), "nobody typed the key");
    }

    /// Some callers unlock while they hold the lock of the files. The unlock
    /// itself must come back then, also beside a stopped run.
    #[test]
    fn an_unlock_comes_back_while_its_caller_holds_the_file_lock() {
        let home = unprotected_home();
        let dir = home.path().canonicalize().unwrap();
        assert!(stop_after(12, || protect(&dir)).is_none());
        HomeKeyVault::lock(&dir);
        let (send, done) = std::sync::mpsc::channel();
        let held = dir.clone();
        std::thread::spawn(move || {
            let _files = principal_root_object_mutation_lock(&held).lock().unwrap();
            let _lifecycle = lock_principal_root_lifecycle(&held).unwrap();
            let unlocked = HomeKeyVault::unlock_for_test(&held);
            send.send(unlocked.map_err(|error| format!("{error:#}")))
        });
        done.recv_timeout(std::time::Duration::from_secs(20))
            .expect("the unlock waits for a lock that its own caller holds")
            .unwrap();
        // It only unlocked: the run is still there for the next one to finish.
        assert!(reads::protection_was_stopped(&dir).unwrap());
    }

    /// Finder leaves a file in Documents, or the owner puts a photo there. Home
    /// starts locked, says so, and protects the file when it is unlocked.
    #[test]
    fn a_file_put_into_a_folder_by_hand_is_protected_at_the_next_unlock() {
        let home = unprotected_home();
        let dir = &home.path().canonicalize().unwrap();
        protect(dir).unwrap();
        let said = || {
            crate::api::home_lock_gateway::home_lock_status(dir)
                .unwrap()
                .protection_stopped
        };
        let sealed = |name: &str, text: &[u8]| {
            let root = principal_localhost_root(OWNER);
            let path = file(dir, name);
            assert_ne!(std::fs::read(&path).unwrap(), text, "{name}");
            let read = read_principal_root_object(dir, OWNER, &root, &uri(name), &path).unwrap();
            assert_eq!(read, text, "{name}");
        };
        HomeKeyVault::lock(dir);
        assert_eq!(said(), None);
        std::fs::write(file(dir, ".DS_Store"), b"from Finder").unwrap();
        verify_ready_at_start(dir).unwrap();
        assert!(!HomeKeyVault::is_unlocked(dir));
        assert_eq!(said().as_deref(), Some(reads::PROTECTS_ON_UNLOCK));
        assert_eq!(
            std::fs::read(file(dir, ".DS_Store")).unwrap(),
            b"from Finder"
        );
        unlock(dir).unwrap();
        sealed(".DS_Store", b"from Finder");
        // The next start has nothing left to do.
        HomeKeyVault::lock(dir);
        verify_ready_after_prepare(dir).unwrap();
        assert_eq!(said(), None);
        // The file came after the start: the page's unlock protects it too.
        std::fs::write(file(dir, "photo.jpg"), b"a picture").unwrap();
        let phrase = Zeroizing::new("test Home passphrase".to_owned());
        HomeKeyVault::wallet_candidate(dir, phrase, &|| Ok(())).unwrap();
        HomeKeyVault::unlock_for_test(dir).unwrap();
        sealed("photo.jpg", b"a picture");
        for (name, text) in FILES {
            sealed(name, text);
        }
    }

    /// What one run cannot protect, and what Home keeps for itself, does not
    /// wait for the unlock: the start names it and says what to do.
    #[test]
    fn a_file_that_cannot_wait_for_the_unlock_is_named_at_the_start() {
        let home = unprotected_home();
        let dir = &home.path().canonicalize().unwrap();
        protect(dir).unwrap();
        HomeKeyVault::lock(dir);
        let refused = |path: &Path, bytes: &[u8]| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
            let error = verify_ready_at_start(dir).unwrap_err().to_string();
            assert!(!reads::protection_was_stopped(dir).unwrap());
            assert!(!error.contains("principal-root-upgrade"), "{error}");
            std::fs::remove_file(path).unwrap();
            verify_ready_at_start(dir).unwrap();
            error
        };
        let film = refused(&file(dir, "film.mov"), &vec![0; 17 * 1024 * 1024]);
        assert!(
            film.starts_with("Documents/film.mov is not encrypted and is 17 MiB.")
                && film.contains("Move it out of your Home's data folder"),
            "{film}"
        );
        let root = principal_localhost_root(OWNER);
        let saves = format!("{root}/.AppData/LocalHost/GBA/game.sav");
        let saves = refused(
            &rooted_localhost_fs_path(dir, &saves).unwrap(),
            b"a saved game",
        );
        assert!(
            saves.contains("including .AppData/LocalHost/GBA/game.sav. Home is closed")
                && saves.contains("Move them out of your Home's data folder, keep them"),
            "{saves}"
        );
    }

    /// The command that a refused start prints names a program that is still
    /// there when Home has ended.
    #[test]
    fn the_printed_command_names_the_installed_program() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        assert_eq!(
            reads::lasting_program(dir),
            std::env::current_exe().unwrap()
        );
        let installed = dir.join("elastos");
        std::fs::write(&installed, b"the installed program").unwrap();
        let sources = serde_json::json!({
            "schema": "elastos.trusted-sources/v1",
            "default_source": "publisher",
            "sources": [{"name": "publisher", "install_path": installed}],
        });
        let sources = serde_json::from_value(sources).unwrap();
        crate::sources::save_trusted_sources(dir, &sources).unwrap();
        assert_eq!(reads::lasting_program(dir), installed);
    }

    /// The same Home with its plain key, as one that never set a passphrase.
    fn without_a_passphrase(dir: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let archive = HomeKeyVault::archive_key(dir).unwrap();
        HomeKeyVault::lock(dir);
        let plain = recovery_archive_key_path(dir).unwrap();
        std::fs::remove_file(plain.with_extension("key.enc")).unwrap();
        std::fs::write(&plain, archive.as_ref()).unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    /// A Home without a passphrase stops at every step of the first protection,
    /// and again at every step of the start that finishes it.
    #[test]
    fn without_a_passphrase_the_next_start_finishes_a_stopped_run() {
        for steps in 0.. {
            assert!(steps < 200, "the run has no end");
            let home = unprotected_home();
            let dir = &home.path().canonicalize().unwrap();
            let done = stop_after(steps, || protect(dir));
            without_a_passphrase(dir);
            if steps % 6 == 0 {
                for again in 0.. {
                    assert!(again < 200, "the start has no end");
                    if let Some(started) = stop_after(again, || verify_ready_at_start(dir)) {
                        started.unwrap_or_else(|error| panic!("{steps}/{again}: {error:#}"));
                        break;
                    }
                }
            } else {
                verify_ready_at_start(dir).unwrap_or_else(|error| panic!("{steps}: {error:#}"));
            }
            assert!(!reads::protection_was_stopped(dir).unwrap(), "{steps}");
            let root = principal_localhost_root(OWNER);
            if load_principal_root_protection(dir, OWNER, &root)
                .unwrap()
                .is_none()
            {
                // It stopped before there was any protection to finish.
                assert_eq!(names(dir), FILES.map(|(name, _)| name));
                protect(dir).unwrap();
            }
            assert_protected(dir, &format!("step {steps}"));
            verify_ready_after_prepare(dir).unwrap();
            if let Some(done) = done {
                done.unwrap();
                assert!(steps > 20, "{steps}");
                break;
            }
        }
    }

    /// Without a passphrase the check itself still refuses. The step in front of it
    /// is what finishes the run.
    #[test]
    fn without_a_passphrase_a_stopped_run_still_stops_the_start() {
        use std::os::unix::fs::PermissionsExt;
        let home = unprotected_home();
        let dir = &home.path().canonicalize().unwrap();
        assert!(stop_after(12, || protect(dir)).is_none());
        assert!(principal_root_migration_journal_path(dir).unwrap().exists());
        // The same Home with its plain key, as one that never set a passphrase.
        let archive = HomeKeyVault::archive_key(dir).unwrap();
        HomeKeyVault::lock(dir);
        let plain = recovery_archive_key_path(dir).unwrap();
        std::fs::remove_file(plain.with_extension("key.enc")).unwrap();
        std::fs::write(&plain, archive.as_ref()).unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o600)).unwrap();
        let error = verify_ready_after_prepare(dir).unwrap_err().to_string();
        assert!(error.contains("migration is incomplete"), "{error}");
    }
}
