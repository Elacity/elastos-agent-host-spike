use ed25519_dalek::SigningKey;
use elastos_identity::encode_signing_key_did;
use elastos_server::signature_envelope::{sign_envelope, MAX_ENVELOPE_BYTES, MAX_REVIEW_BYTES};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const DOMAIN: &str = "elastos.security-audit.v1";
const SCHEMA: &str = "elastos.security-audit.record/v1";
const SURFACES: [&str; 6] = [
    "admission",
    "confinement",
    "embedded-loader",
    "enclave-wipe",
    "paid-proof",
    "sign-in-and-updates",
];
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const FAMILIES: [&str; 4] = ["gemini", "codex", "grok", "deepseek"];
const REPORTS: &str = "docs/security-audit/reports/";
const SOURCE_FILE: &str = "elastos/crates/elastos-module-record/src/lib.rs";
const SOURCE: &[u8] = b"mod tests {\n    #[test]\n    fn case() {}\n}\n";

struct Fixture {
    _dir: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
    envelope: PathBuf,
    key: SigningKey,
    custodian_did: String,
    record: Value,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (home, repo) = (dir.path().join("home"), dir.path().join("repo copy 1"));
        let envelope = dir.path().join("audit.envelope.json");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(repo.join(REPORTS)).unwrap();
        fs::write(repo.join("SECURITY.md"), "## Open Findings\n").unwrap();
        // The program accepts only its own scope, so the copy has the same paths.
        fs::create_dir_all(repo.join("elastos")).unwrap();
        let tree = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .unwrap();
        for list in [
            "docs/security-audit/SCOPE.json",
            "elastos/trusted-code.json",
        ] {
            fs::write(repo.join(list), fs::read(tree.join(list)).unwrap()).unwrap();
        }
        let scope = fs::read(repo.join("docs/security-audit/SCOPE.json")).unwrap();
        let scope: Value = serde_json::from_slice(&scope).unwrap();
        for path in SURFACES
            .iter()
            .flat_map(|name| scope[name].as_array().unwrap())
        {
            let path = repo.join(path.as_str().unwrap());
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, SOURCE).unwrap();
        }
        let key = SigningKey::from_bytes(&[61; 32]);
        let custodian_did = encode_signing_key_did(&key);
        let hash = hex::encode(Sha256::digest(SOURCE));
        let surfaces = SURFACES.map(|name| {
            let files = scope[name].as_array().unwrap().iter();
            let files = files.map(|path| json!([path, hash]));
            json!({"name": name, "files": files.collect::<Vec<_>>()})
        });
        let read =
            SURFACES.map(|name| json!({"surface": name, "written_percent": 0, "repaired": false}));
        let reviewers = FAMILIES.map(|family| {
            let report = format!("{REPORTS}{family}.md");
            let text = format!("# SEC-AUD / {family}\n{COMMIT}\n");
            fs::write(repo.join(&report), &text).unwrap();
            json!({
                "family": family, "model": "Review: v1 📋", "verdict": "PASS",
                "read": read,
                "report_path": report, "report_sha256": hex::encode(Sha256::digest(text)),
            })
        });
        let record = json!({
            "schema": SCHEMA, "commit": COMMIT, "surfaces": surfaces, "reviewers": reviewers, "declined": [],
            "human_signoff": {"custodian_did": custodian_did},
            "findings": [{"id": "A: 1", "severity": "High", "status": "Fixed",
                "regression_test": "tests::case", "security": true, "changed_code": true}],
        });
        let fx = Self {
            _dir: dir,
            home,
            repo,
            envelope,
            key,
            custodian_did,
            record,
        };
        fx.write_signed(&fx.key, &fx.record, DOMAIN);
        fx
    }

    fn write_signed(&self, key: &SigningKey, value: &Value, domain: &str) -> Vec<u8> {
        let bytes = sign_envelope(key, &serde_json::to_vec(value).unwrap(), domain).unwrap();
        fs::write(&self.envelope, &bytes).unwrap();
        bytes
    }

    fn run(&self, file: &Path, repo: Option<&Path>, pins: &[&str], cwd: Option<&Path>) -> Output {
        let mut args = vec!["security", "verify-audit", file.to_str().unwrap()];
        if let Some(dir) = repo {
            args.extend(["--repo", dir.to_str().unwrap()]);
        }
        for pin in pins {
            args.extend(["--custodian", *pin]);
        }
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_elastos"));
        cmd.args(&args)
            .env("HOME", &self.home)
            .env("XDG_DATA_HOME", self.home.join(".local/share"));
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        cmd.output().expect("run elastos binary")
    }

    fn verify(&self) -> Output {
        let p = [self.custodian_did.as_str()];
        self.run(&self.envelope, Some(&self.repo), &p, None)
    }
}

fn ok(output: &Output, label: &str) -> String {
    let out = String::from_utf8_lossy(&output.stdout).into_owned();
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{label} failed:\n{out}\n{err}");
    out
}

fn fail(output: &Output, expected: &str) {
    let out = String::from_utf8_lossy(&output.stdout);
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "want {expected:?}:\n{out}\n{err}");
    assert!(out.is_empty(), "failure wrote stdout:\n{out}\n{err}");
    assert!(err.contains(expected), "missing {expected:?} in:\n{err}");
}

#[test]
fn verify_audit_accepts_valid_fixture_and_boundary_inputs() {
    let fx = Fixture::new();
    let stdout = ok(&fx.verify(), "valid fixture");
    for needle in [
        "Custodian-signed internal AI security review",
        fx.custodian_did.as_str(),
        SCHEMA,
        "  sign-in-and-updates: 142 files",
        "    codex judged it (wrote 0 %)",
        COMMIT,
        "Not covered: messages between Homes.",
        "Trusted files in no area, by reason:",
    ] {
        assert!(stdout.contains(needle), "missing {needle:?}: {stdout}");
    }
    let pin = [fx.custodian_did.as_str()];
    // Default --repo uses the current working directory.
    ok(
        &fx.run(&fx.envelope, None, &pin, Some(&fx.repo)),
        "default repo",
    );
    // At-limit custodian count (64) passes.
    let other_did = encode_signing_key_did(&SigningKey::from_bytes(&[7; 32]));
    let mut pins = vec![other_did.as_str(); 63];
    pins.push(&fx.custodian_did);
    ok(
        &fx.run(&fx.envelope, Some(&fx.repo), &pins, None),
        "64 pins",
    );
    // Ordinary symlink to a valid envelope passes on Unix.
    #[cfg(unix)]
    {
        let link = fx._dir.path().join("latest.envelope.json");
        std::os::unix::fs::symlink(&fx.envelope, &link).unwrap();
        ok(&fx.run(&link, Some(&fx.repo), &pin, None), "symlink");
    }
    // Ordinary closed SECURITY.md markers and resolved/top-level sections pass.
    for closed_md in [
        "## Open Findings\n\nNone.\n\n## Resolved Findings\n- Fixed item\n",
        "## Open Findings\n\nNo open findings.\n\n# Architecture\n- Note\n",
    ] {
        fs::write(fx.repo.join("SECURITY.md"), closed_md).unwrap();
        ok(&fx.verify(), "closed SECURITY.md");
    }
    fs::write(fx.repo.join("SECURITY.md"), "## Open Findings\n").unwrap();
    // With every file of the scope a record is past the limit of the other domains. It
    // passes as it is, and so does one at the limit of a review.
    let mut padded = fs::read(&fx.envelope).unwrap();
    assert!(padded.len() > MAX_ENVELOPE_BYTES);
    for limit in [padded.len(), MAX_REVIEW_BYTES] {
        padded.resize(limit, b' ');
        fs::write(&fx.envelope, &padded).unwrap();
        ok(&fx.verify(), "exact limit");
    }
}

#[test]
fn verify_audit_rejects_changed_byte_missing_files_and_oversized_inputs() {
    let fx = Fixture::new();
    let pin = [fx.custodian_did.as_str()];
    let r = Some(fx.repo.as_path());
    // Changed byte in audited source file and in reviewer report.
    fs::write(fx.repo.join(SOURCE_FILE), b"sourcE").unwrap();
    fail(&fx.verify(), "Source digest mismatch");
    fs::write(fx.repo.join(SOURCE_FILE), SOURCE).unwrap();
    fs::write(fx.repo.join(format!("{REPORTS}codex.md")), b"Codex").unwrap();
    fail(&fx.verify(), "Report digest mismatch");
    let report = format!("# SEC-AUD / codex\n{COMMIT}\n");
    fs::write(fx.repo.join(format!("{REPORTS}codex.md")), report).unwrap();
    // Missing audited file.
    fs::remove_file(fx.repo.join(SOURCE_FILE)).unwrap();
    fail(&fx.verify(), "Cannot read audit evidence");
    fs::write(fx.repo.join(SOURCE_FILE), SOURCE).unwrap();
    // Missing envelope, directory as envelope, missing --repo, file as --repo.
    let missing = fx._dir.path().join("missing.envelope.json");
    fail(
        &fx.run(&missing, r, &pin, None),
        "Cannot open audit envelope",
    );
    #[cfg(unix)]
    fail(&fx.run(&fx.repo, r, &pin, None), "must be a regular file");
    #[cfg(not(unix))]
    {
        let out = fx.run(&fx.repo, r, &pin, None);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "directory as envelope must fail");
        assert!(out.stdout.is_empty(), "failure wrote stdout");
        assert!(
            err.contains("must be a regular file") || err.contains("Cannot open audit envelope"),
            "unexpected error for directory as envelope: {err}"
        );
    }
    let no_repo = fx._dir.path().join("no-such-repo");
    fail(
        &fx.run(&fx.envelope, Some(&no_repo), &pin, None),
        "Cannot open repository directory",
    );
    fail(
        &fx.run(&fx.envelope, Some(&fx.envelope), &pin, None),
        "must be a directory",
    );
    // Oversized envelope (> MAX_REVIEW_BYTES).
    let mut oversized = fs::read(&fx.envelope).unwrap();
    oversized.resize(MAX_REVIEW_BYTES + 1, b' ');
    fs::write(&fx.envelope, &oversized).unwrap();
    fail(&fx.verify(), "Audit envelope exceeds 136192 bytes");
    fx.write_signed(&fx.key, &fx.record, DOMAIN);
    #[cfg(unix)]
    {
        // Symlink inside --repo for audited evidence is rejected.
        let target = fx._dir.path().join("outside.rs");
        fs::write(&target, SOURCE).unwrap();
        fs::remove_file(fx.repo.join(SOURCE_FILE)).unwrap();
        std::os::unix::fs::symlink(&target, fx.repo.join(SOURCE_FILE)).unwrap();
        fail(&fx.verify(), "Cannot read audit evidence");
        fs::remove_file(fx.repo.join(SOURCE_FILE)).unwrap();
        fs::write(fx.repo.join(SOURCE_FILE), SOURCE).unwrap();
        // FIFO passed as envelope is rejected without hanging.
        let fifo = fx._dir.path().join("audit.fifo");
        nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::S_IRWXU).unwrap();
        fail(&fx.run(&fifo, r, &pin, None), "must be a regular file");
    }
}

#[test]
fn verify_audit_rejects_wrong_signer_and_invalid_custodians() {
    let fx = Fixture::new();
    let other_did = encode_signing_key_did(&SigningKey::from_bytes(&[7; 32]));
    let r = Some(fx.repo.as_path());
    // Wrong custodian pin and missing --custodian flag.
    fail(
        &fx.run(&fx.envelope, r, &[&other_did], None),
        "Untrusted custodian",
    );
    fail(&fx.run(&fx.envelope, r, &[], None), "--custodian");
    // Invalid custodian DID values (empty, malformed, upper-case).
    for bad in ["", "not-a-key", &fx.custodian_did.to_ascii_uppercase()] {
        fail(
            &fx.run(&fx.envelope, r, &[bad], None),
            "Invalid custodian list",
        );
    }
    // Over-limit custodian count (65).
    let mut pins = vec![other_did.as_str(); 64];
    pins.push(&fx.custodian_did);
    fail(&fx.run(&fx.envelope, r, &pins, None), "Too many custodians");
    // Wrong signature domain and 1-byte tamper of the signature. Another domain has less
    // room, so this record names no file: its own domain gets as far as its fields.
    let mut short = fx.record.clone();
    short["surfaces"] = json!([]);
    fx.write_signed(&fx.key, &short, DOMAIN);
    fail(&fx.verify(), "Invalid audit fields");
    fx.write_signed(&fx.key, &short, "other.domain.v1");
    fail(&fx.verify(), "Invalid signed envelope");
    let raw = fx.write_signed(&fx.key, &fx.record, DOMAIN);
    let mut env_json: Value = serde_json::from_slice(&raw).unwrap();
    let s = env_json["signatures"][0]["sig"].as_str().unwrap();
    let mut sig = s.as_bytes().to_vec();
    sig[0] = if sig[0] == b'0' { b'1' } else { b'0' };
    env_json["signatures"][0]["sig"] = json!(String::from_utf8(sig).unwrap());
    fs::write(&fx.envelope, serde_json::to_vec(&env_json).unwrap()).unwrap();
    fail(&fx.verify(), "Invalid signed envelope");
}

#[test]
fn verify_audit_rejects_missing_surface_and_open_findings() {
    let fx = Fixture::new();
    // Missing surface (duplicate surface omits "admission") and fewer than 6 surfaces.
    let mut missing_surface = fx.record.clone();
    missing_surface["surfaces"][0]["name"] = json!("paid-proof");
    fx.write_signed(&fx.key, &missing_surface, DOMAIN);
    fail(&fx.verify(), "Incomplete audit scope");
    let mut five_surfaces = fx.record.clone();
    five_surfaces["surfaces"].as_array_mut().unwrap().pop();
    fx.write_signed(&fx.key, &five_surfaces, DOMAIN);
    fail(&fx.verify(), "Invalid audit fields");
    // A file of the scope that the signed record leaves out.
    let mut left_out = fx.record.clone();
    left_out["surfaces"][2]["files"]
        .as_array_mut()
        .unwrap()
        .pop();
    fx.write_signed(&fx.key, &left_out, DOMAIN);
    fail(&fx.verify(), "Audited files differ from the audit scope");
    // Open finding in record.findings.
    let mut open_finding = fx.record.clone();
    open_finding["findings"][0]["status"] = json!("Open");
    fx.write_signed(&fx.key, &open_finding, DOMAIN);
    fail(&fx.verify(), "Finding requires a fix");
    // An entry of SECURITY.md that is serious, or that the signer did not accept by name.
    fx.write_signed(&fx.key, &fx.record, DOMAIN);
    for (entry, why) in [
        ("- Open bug", "An open finding has no heading"),
        (
            "### Capability state and key rotation are not restart safe",
            "A required fix is still open",
        ),
        (
            "### Other finding\n**Severity:** High",
            "A Critical or High finding is open",
        ),
        (
            "### Other finding\n**Severity:** Low",
            "An open finding is not accepted in the signed record",
        ),
    ] {
        let text = format!("## Open Findings\n{entry}\n");
        fs::write(fx.repo.join("SECURITY.md"), text).unwrap();
        fail(&fx.verify(), why);
    }
    fs::write(fx.repo.join("SECURITY.md"), "# Security\n").unwrap();
    fail(&fx.verify(), "Missing Open Findings section");
}

/// Run `sign-review` from a script in a terminal, as a person may, and give `answer`
/// when it asks: (ended well, screen).
#[cfg(unix)]
fn sign_in_terminal(fx: &Fixture, draft: &Path, key: &Path, answer: &str) -> (bool, String) {
    use std::io::{Read, Write};
    use std::os::fd::FromRawFd;
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty writes two fresh descriptors. Each File takes ownership once.
    let (mut master, slave) = unsafe {
        let null = std::ptr::null_mut();
        let made = libc::openpty(
            &mut master,
            &mut slave,
            null,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(made, 0);
        (fs::File::from_raw_fd(master), fs::File::from_raw_fd(slave))
    };
    let program = sign_command(fx, draft, key);
    let mut command = Command::new("sh");
    command
        .args(["-c", "\"$0\" \"$@\"; exit $?"])
        .arg(program.get_program())
        .args(program.get_args());
    for (name, value) in program.get_envs() {
        command.env(name, value.unwrap());
    }
    // SAFETY: both calls are async-signal-safe. They give the script a session whose
    // terminal is its own, so a command that leaves the foreground cannot read it.
    unsafe {
        use std::os::unix::process::CommandExt as _;
        command.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command
        .stdin(slave.try_clone().unwrap())
        .stdout(slave.try_clone().unwrap())
        .stderr(slave);
    let mut child = command.spawn().unwrap();
    drop(command);
    // A command that waits for ever is ended with its session.
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let script = child.id() as i32;
    let watch = std::thread::spawn(move || {
        if stopped.recv_timeout(std::time::Duration::from_secs(30))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            // SAFETY: the script is not waited for before this thread ends.
            unsafe { libc::kill(script, libc::SIGKILL) };
        }
    });
    let (mut screen, mut chunk, mut asked) = (Vec::new(), [0; 1024], false);
    // The terminal ends with 0 bytes on macOS and with an error on Linux.
    while let Ok(count @ 1..) = master.read(&mut chunk) {
        screen.extend_from_slice(&chunk[..count]);
        if !asked && String::from_utf8_lossy(&screen).contains("Anything else stops: ") {
            asked = true;
            writeln!(master, "{answer}").unwrap();
        }
    }
    drop(stop);
    watch.join().unwrap();
    let ended = child.wait().unwrap().success();
    (ended, String::from_utf8_lossy(&screen).into_owned())
}

#[cfg(unix)]
fn sign_command(fx: &Fixture, draft: &Path, key: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_elastos"));
    command
        .args(["security", "sign-review"])
        .arg(draft)
        .arg("--repo")
        .arg(&fx.repo)
        .arg("--key")
        .arg(key)
        .arg("--out")
        .arg(fx.home.join("signed.json"))
        .env("HOME", &fx.home)
        .env("XDG_DATA_HOME", fx.home.join(".local/share"));
    command
}

#[cfg(unix)]
#[test]
fn a_person_signs_a_review_only_after_reading_it() {
    let mut fx = Fixture::new();
    let open = json!({"id": "Slow requests", "severity": "Low", "status": "AcceptedFollowUp",
        "regression_test": null, "tracking_issue": "#86", "security": true, "changed_code": false});
    fx.record["findings"].as_array_mut().unwrap().push(open);
    fx.record["reviewers"][1]["read"][3]["written_percent"] = json!(62);
    fx.record["declined"] = json!(["glm"]);
    let draft = fx.home.join("draft.json");
    let signed = fx.home.join("signed.json");
    let (key, other) = (fx.home.join("mine.key"), fx.home.join("other.key"));
    fs::write(&key, hex::encode(fx.key.to_bytes())).unwrap();
    fs::write(&other, hex::encode([7; 32])).unwrap();
    fs::write(&draft, fx.record.to_string()).unwrap();

    // Without a terminal there is no person.
    let output = sign_command(&fx, &draft, &key).output().unwrap();
    fail(&output, "Only a person can sign a review");
    for (key, answer, why) in [
        (&key, "yes", "Nothing was signed."),
        (
            &other,
            "SIGN",
            "This key is not the one that the review names.",
        ),
    ] {
        let (ended, screen) = sign_in_terminal(&fx, &draft, key, answer);
        assert!(!ended && screen.contains(why), "{screen}");
        assert!(!signed.exists());
    }
    // The name of the signer is a key, never text that moves the cursor.
    let mut painted = fx.record.clone();
    painted["human_signoff"]["custodian_did"] = json!("did:key:z6Mk\u{1b}[2J\u{202e}");
    fs::write(&draft, painted.to_string()).unwrap();
    let (ended, screen) = sign_in_terminal(&fx, &draft, &key, "SIGN");
    assert!(!ended && screen.contains("Invalid signoff key"), "{screen}");
    assert!(!screen.contains(['\u{1b}', '\u{202e}']), "{screen:?}");
    fs::write(&draft, fx.record.to_string()).unwrap();
    // A review that does not hold is refused before the question.
    fs::write(fx.repo.join(SOURCE_FILE), b"sourcE").unwrap();
    let (ended, screen) = sign_in_terminal(&fx, &draft, &key, "SIGN");
    assert!(!ended && screen.contains("Source digest mismatch"));
    assert!(!screen.contains("Type SIGN"), "{screen}");
    fs::write(fx.repo.join(SOURCE_FILE), SOURCE).unwrap();

    let (ended, screen) = sign_in_terminal(&fx, &draft, &key, "SIGN");
    assert!(ended, "{screen}");
    let (screen, _) = screen.split_once("Type SIGN").expect("a question");
    for shown in [
        COMMIT,
        "deepseek (Review: v1 📋): docs/security-audit/reports/deepseek.md",
        "    codex read it, but may not judge its own work (wrote 62 %)",
        "    gemini judged it (wrote 0 %)",
        "Asked, but declined to review: glm",
        "Not covered: messages between Homes.",
        "Trusted files in no area, by reason:",
        "review by 4 AI families",
        "Findings that stay open (1):",
        "Low: Slow requests (followed up in #86)",
        "High: A: 1 (test tests::case)",
        "It is not an outside audit.",
        fx.custodian_did.as_str(),
    ] {
        assert!(screen.contains(shown), "missing {shown:?}: {screen}");
    }
    let scope = fs::read(fx.repo.join("docs/security-audit/SCOPE.json")).unwrap();
    let scope: Value = serde_json::from_slice(&scope).unwrap();
    let left_out = scope["outside"].as_object().unwrap().iter();
    let left_out: String = left_out
        .map(|(reason, files)| format!("  {reason}: {}\n", files.as_array().unwrap().len()))
        .collect();
    let plain = screen.replace('\r', "");
    let named = format!("Trusted files in no area, by reason:\n{left_out}");
    assert!(plain.contains(&named), "missing {named:?}: {plain}");
    let pin = [fx.custodian_did.as_str()];
    let shown = ok(
        &fx.run(&signed, Some(&fx.repo), &pin, None),
        "signed by a person",
    );
    assert!(shown.contains("Asked, but declined to review: glm"));
    // A signed review is never replaced.
    let before = fs::read(&signed).unwrap();
    let (ended, _) = sign_in_terminal(&fx, &draft, &key, "SIGN");
    assert!(!ended && fs::read(&signed).unwrap() == before);
    // No attempt left a half-written file behind.
    let kept = fs::read_dir(&fx.home).unwrap();
    let kept = kept.filter(|entry| entry.as_ref().unwrap().path().is_file());
    assert_eq!(kept.count(), 4);
}

/// A review with many findings in long words: a person reads all of it, signs it, and
/// everybody can check it.
#[cfg(unix)]
#[test]
fn a_person_signs_a_review_with_sixty_long_findings() {
    let mut fx = Fixture::new();
    let id = "Capability state and key rotation are not restart safe: agents, off until the owner turns them on";
    let test = "tests::test_try_use_token_fails_closed_when_use_counts_target_is_directory";
    let issue = "https://github.com/elastos/elastos-runtime/issues/285";
    let findings = (0..60).map(|n| {
        json!({"id": format!("{n} {id}"), "severity": "Low", "status": "AcceptedFollowUp",
            "regression_test": test, "tracking_issue": issue, "security": true, "changed_code": true})
    });
    fx.record["findings"] = findings.collect();
    let (draft, key) = (fx.home.join("draft.json"), fx.home.join("mine.key"));
    fs::write(&key, hex::encode(fx.key.to_bytes())).unwrap();
    // A person may lay the draft out to read it. That form has to fit as well.
    fs::write(&draft, serde_json::to_vec_pretty(&fx.record).unwrap()).unwrap();
    let (ended, screen) = sign_in_terminal(&fx, &draft, &key, "SIGN");
    assert!(ended, "{screen}");
    for n in 0..60 {
        let row = format!("  Low: {n} {id} (followed up in {issue})");
        assert!(screen.contains(&row), "missing {row:?}: {screen}");
    }
    let signed = fx.home.join("signed.json");
    assert!(fs::metadata(&signed).unwrap().len() > MAX_ENVELOPE_BYTES as u64);
    let pin = [fx.custodian_did.as_str()];
    let shown = ok(&fx.run(&signed, Some(&fx.repo), &pin, None), "long review");
    assert!(shown.contains("Findings:  60 recorded"), "{shown}");
}
