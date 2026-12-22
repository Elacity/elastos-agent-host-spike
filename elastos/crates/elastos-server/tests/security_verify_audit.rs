use ed25519_dalek::SigningKey;
use elastos_identity::encode_signing_key_did;
use elastos_server::signature_envelope::{sign_envelope, MAX_ENVELOPE_BYTES};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const DOMAIN: &str = "elastos.security-audit.v1";
const SCHEMA: &str = "elastos.security-audit.record/v1";
const SURFACES: [&str; 5] = [
    "admission",
    "confinement",
    "embedded-loader",
    "enclave-wipe",
    "paid-proof",
];
const FAMILIES: [&str; 4] = ["gemini-carbon", "codex", "grok", "deepseek"];
const REPORTS: &str = "docs/security-audit/reports/";
const SOURCE_FILE: &str = "source 📄.rs";
const FILES: [&str; 3] = [
    SOURCE_FILE,
    "elastos/crates/elastos-server/src/api/capsule_inventory/preparation.rs",
    "elastos/crates/elastos-server/src/api/gateway.rs",
];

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
        for path in FILES {
            fs::create_dir_all(repo.join(path).parent().unwrap()).unwrap();
            fs::write(repo.join(path), b"source").unwrap();
        }
        let scope = SURFACES.map(|name| (name.to_string(), json!(FILES)));
        let scope = Value::from_iter(scope).to_string();
        fs::write(repo.join("docs/security-audit/SCOPE.json"), scope).unwrap();
        let trusted = json!({"schema": "elastos.trusted-code/v1", "files": [SOURCE_FILE]});
        fs::write(repo.join("elastos/trusted-code.json"), trusted.to_string()).unwrap();
        let key = SigningKey::from_bytes(&[61; 32]);
        let custodian_did = encode_signing_key_did(&key);
        let hash = hex::encode(Sha256::digest(b"source"));
        let files = FILES.map(|path| json!({"path": path, "sha256": hash}));
        let surfaces = SURFACES.map(|name| json!({"name": name, "files": files}));
        let reviewers = FAMILIES.map(|family| {
            let report = format!("{REPORTS}{family}.md");
            fs::write(repo.join(&report), family).unwrap();
            json!({
                "family": family, "model": "Review: v1 📋", "verdict": "PASS",
                "surfaces": SURFACES, "authored_exclusion_confirmed": true,
                "report_path": report, "report_sha256": hex::encode(Sha256::digest(family)),
            })
        });
        let record = json!({
            "schema": SCHEMA, "surfaces": surfaces, "reviewers": reviewers,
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
        "Custodian-signed internal four-family AI security review",
        fx.custodian_did.as_str(),
        SCHEMA,
        "Surfaces:  5",
        "Reviewers: 4",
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
    // At-limit envelope size (exact MAX_ENVELOPE_BYTES) passes.
    let mut padded = fs::read(&fx.envelope).unwrap();
    padded.resize(MAX_ENVELOPE_BYTES, b' ');
    fs::write(&fx.envelope, &padded).unwrap();
    ok(&fx.verify(), "exact MAX_ENVELOPE_BYTES");
}

#[test]
fn verify_audit_rejects_changed_byte_missing_files_and_oversized_inputs() {
    let fx = Fixture::new();
    let pin = [fx.custodian_did.as_str()];
    let r = Some(fx.repo.as_path());
    // Changed byte in audited source file and in reviewer report.
    fs::write(fx.repo.join(SOURCE_FILE), b"sourcE").unwrap();
    fail(&fx.verify(), "Source digest mismatch");
    fs::write(fx.repo.join(SOURCE_FILE), b"source").unwrap();
    fs::write(fx.repo.join(format!("{REPORTS}codex.md")), b"Codex").unwrap();
    fail(&fx.verify(), "Report digest mismatch");
    fs::write(fx.repo.join(format!("{REPORTS}codex.md")), b"codex").unwrap();
    // Missing audited file.
    fs::remove_file(fx.repo.join(SOURCE_FILE)).unwrap();
    fail(&fx.verify(), "Cannot read audit evidence");
    fs::write(fx.repo.join(SOURCE_FILE), b"source").unwrap();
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
    // Oversized envelope (> MAX_ENVELOPE_BYTES).
    let mut oversized = fs::read(&fx.envelope).unwrap();
    oversized.resize(MAX_ENVELOPE_BYTES + 1, b' ');
    fs::write(&fx.envelope, &oversized).unwrap();
    fail(&fx.verify(), "Audit envelope exceeds 65536 bytes");
    fx.write_signed(&fx.key, &fx.record, DOMAIN);
    #[cfg(unix)]
    {
        // Symlink inside --repo for audited evidence is rejected.
        let target = fx._dir.path().join("outside.rs");
        fs::write(&target, b"source").unwrap();
        fs::remove_file(fx.repo.join(SOURCE_FILE)).unwrap();
        std::os::unix::fs::symlink(&target, fx.repo.join(SOURCE_FILE)).unwrap();
        fail(&fx.verify(), "Cannot read audit evidence");
        fs::remove_file(fx.repo.join(SOURCE_FILE)).unwrap();
        fs::write(fx.repo.join(SOURCE_FILE), b"source").unwrap();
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
    // Wrong signature domain and 1-byte tamper of the signature.
    fx.write_signed(&fx.key, &fx.record, "other.domain.v1");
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
    // Missing surface (duplicate surface omits "admission") and fewer than 5 surfaces.
    let mut missing_surface = fx.record.clone();
    missing_surface["surfaces"][0]["name"] = json!("paid-proof");
    fx.write_signed(&fx.key, &missing_surface, DOMAIN);
    fail(&fx.verify(), "Incomplete audit scope");
    let mut four_surfaces = fx.record.clone();
    four_surfaces["surfaces"].as_array_mut().unwrap().pop();
    fx.write_signed(&fx.key, &four_surfaces, DOMAIN);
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
    // Open findings (any bullet, heading, or prose) and missing heading in SECURITY.md.
    fx.write_signed(&fx.key, &fx.record, DOMAIN);
    for open_md in [
        "## Open Findings\n- Open bug\n",
        "## Open Findings\n* Open bug\n",
        "## Open Findings\n+ Open bug\n",
        "## Open Findings\n1. Open bug\n",
        "## Open Findings\n### Other finding\n",
        "## Open Findings\n### Capability state and key rotation are not restart safe\n",
        "## Open Findings\nNone. Except one open bug.\n",
        "## Open Findings\n- None\n",
        "## OPEN FINDINGS ##\n- Open bug\n",
        "## Open Findings\n\n## Resolved Findings\n\n## Open Findings\n- Open bug\n",
    ] {
        fs::write(fx.repo.join("SECURITY.md"), open_md).unwrap();
        fail(&fx.verify(), "A required fix is still open");
    }
    fs::write(fx.repo.join("SECURITY.md"), "# Security\n").unwrap();
    fail(&fx.verify(), "Missing Open Findings section");
}
