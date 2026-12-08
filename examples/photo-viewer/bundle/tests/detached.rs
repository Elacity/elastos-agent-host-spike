use std::path::PathBuf;
use std::process::{Command, Output};

use capsule_bundle::*;

struct Fixture {
    temp: tempfile::TempDir,
    root: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("source")).unwrap();
        std::fs::write(root.join("source/capsule.json"), br#"{"schema":"elastos.capsule/v1","name":"x","version":"1.0.0","role":"app","execution":"component","entrypoint":"x.wasm"}"#).unwrap();
        std::fs::write(root.join("source/x.wasm"), b"\0asm").unwrap();
        // Disposable fixture seed stays only in the caller-selected key file.
        std::fs::write(root.join("key"), "42".repeat(32)).unwrap();
        let fixture = Self { temp, root };
        fixture.ok(&["pack", "source", "packed"]);
        fixture
    }
    fn run(&self, args: &[&str]) -> Output {
        assert!(self.temp.path().exists());
        Command::new(env!("CARGO_BIN_EXE_capsule-bundle"))
            .current_dir(&self.root)
            .args(args)
            .output()
            .unwrap()
    }
    fn ok(&self, args: &[&str]) -> Vec<u8> {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!String::from_utf8_lossy(&out.stdout).contains(&"42".repeat(32)));
        assert!(!String::from_utf8_lossy(&out.stderr).contains(&"42".repeat(32)));
        out.stdout
    }
    fn refuses(&self, args: &[&str], code: &str) {
        let out = self.run(args);
        assert!(!out.status.success(), "{args:?}");
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(error.contains(code), "{error}");
        assert!(!error.contains(&"42".repeat(32)));
        assert!(!String::from_utf8_lossy(&out.stdout).contains(&"42".repeat(32)));
    }
    fn sign(&self) {
        self.ok(&["sign", "packed", "--key", "key", "--out", "claim"]);
    }
}

#[test]
fn detached_claim_verifies_packed_cid_and_refuses_changed_bundle() {
    let f = Fixture::new();
    f.sign();
    let cid = closure_cid(&f.root.join("packed")).unwrap().0;
    assert_eq!(
        String::from_utf8(f.ok(&["verify", "packed", "claim"]))
            .unwrap()
            .trim(),
        cid
    );
    let signed = SignedClaim::parse(&std::fs::read(f.root.join("claim")).unwrap()).unwrap();
    assert_eq!(signed.claim.cid, cid);
    let stdout = f.ok(&["sign", "packed", "--key", "key"]);
    assert_eq!(SignedClaim::parse(&stdout).unwrap(), signed);
    let key = ed25519_dalek::SigningKey::from_bytes(&[0x42; 32]);
    let release = ReleasePolicy {
        sequence: 1,
        expires_at: 100,
        publishers: vec![PublisherEntry {
            did: sign::did(&key),
            roles: vec!["app".into()],
            names: None,
        }],
        revoked_dids: vec![],
        revoked_cids: vec![],
    }
    .sign(&key);
    let policy = effective_policy(
        &release,
        &sign::did(&key),
        &LocalConfig::default(),
        1,
        &PolicyFloor::at(f.root.join("floor")),
    )
    .unwrap();
    admit(
        &f.root.join("packed"),
        &signed,
        &policy,
        &[],
        &f.root.join("store"),
        1,
    )
    .unwrap();
    testing::unseal(&f.root.join("store"));
    std::fs::write(f.root.join("packed/x.wasm"), b"\0asn").unwrap();
    f.refuses(&["verify", "packed", "claim"], "cid_mismatch");
}

#[test]
fn detached_claim_is_bound_to_this_bundle_cid() {
    let f = Fixture::new();
    f.sign();
    let packed = f.root.join("packed");
    let cid = closure_cid(&packed).unwrap().0;
    let before = list_closure(&packed).unwrap();
    // A second, validly signed bundle with different bytes and so another CID.
    std::fs::create_dir(f.root.join("source2")).unwrap();
    std::fs::copy(
        f.root.join("source/capsule.json"),
        f.root.join("source2/capsule.json"),
    )
    .unwrap();
    std::fs::write(f.root.join("source2/x.wasm"), b"\0asm\x01").unwrap();
    f.ok(&["pack", "source2", "packed2"]);
    f.ok(&["sign", "packed2", "--key", "key", "--out", "claim2"]);
    let cid2 = closure_cid(&f.root.join("packed2")).unwrap().0;
    assert_ne!(cid2, cid);
    let out = f.ok(&["verify", "packed2", "claim2"]);
    assert_eq!(String::from_utf8(out).unwrap().trim(), cid2);
    // 1. The unchanged first bundle refuses the second bundle's valid claim.
    f.refuses(&["verify", "packed", "claim2"], "cid_mismatch");
    let other = SignedClaim::parse(&std::fs::read(f.root.join("claim2")).unwrap()).unwrap();
    other.verify().unwrap();
    assert_eq!(other.claim.cid, cid2);
    assert_eq!(
        verify_bundle_claim(&packed, &f.root.join("claim2"))
            .unwrap_err()
            .code(),
        "cid_mismatch"
    );
    // 2. This bundle's claim with a tampered signature.
    let mut signed = SignedClaim::parse(&std::fs::read(f.root.join("claim")).unwrap()).unwrap();
    assert_eq!(signed.claim.cid, cid);
    let flipped = if signed.signature.starts_with('0') {
        "1"
    } else {
        "0"
    };
    signed.signature.replace_range(0..1, flipped);
    std::fs::write(f.root.join("bad-signature"), signed.to_bytes()).unwrap();
    f.refuses(&["verify", "packed", "bad-signature"], "signature_invalid");
    // 3. A validly signed claim for this CID whose fields disagree with capsule.json.
    let key = ed25519_dalek::SigningKey::from_bytes(&[0x42; 32]);
    for (field, value) in [("name", "y"), ("version", "1.0.1"), ("role", "viewer")] {
        let mut claim = Claim {
            cid: cid.clone(),
            name: "x".into(),
            version: "1.0.0".into(),
            role: "app".into(),
            publisher_did: sign::did(&key),
        };
        match field {
            "name" => claim.name = value.into(),
            "version" => claim.version = value.into(),
            _ => claim.role = value.into(),
        }
        std::fs::write(f.root.join("wrong-manifest"), claim.sign(&key).to_bytes()).unwrap();
        f.refuses(
            &["verify", "packed", "wrong-manifest"],
            "claim_manifest_mismatch",
        );
    }
    // The first bundle was never changed, and its own claim still verifies.
    assert_eq!(list_closure(&packed).unwrap(), before);
    let out = f.ok(&["verify", "packed", "claim"]);
    assert_eq!(String::from_utf8(out).unwrap().trim(), cid);
}

#[test]
fn detached_io_refuses_links_special_files_and_oversized_inputs() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    f.sign();
    for (target, link, args) in [
        (
            "key",
            "key-link",
            vec!["sign", "packed", "--key", "key-link"],
        ),
        (
            "claim",
            "claim-link",
            vec!["verify", "packed", "claim-link"],
        ),
        (
            "claim",
            "out-link",
            vec!["sign", "packed", "--key", "key", "--out", "out-link"],
        ),
    ] {
        symlink(target, f.root.join(link)).unwrap();
        f.refuses(&args, "symlink_in_path");
    }
    let fifo = std::ffi::CString::new(f.root.join("fifo").to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    f.refuses(&["sign", "packed", "--key", "fifo"], "special_file");
    f.refuses(&["verify", "packed", "fifo"], "special_file");
    for bytes in ["42".repeat(65), "42".repeat(31), "zz".repeat(32)] {
        std::fs::write(f.root.join("bad-key"), bytes).unwrap();
        f.refuses(&["sign", "packed", "--key", "bad-key"], "claim_malformed");
    }
    std::fs::write(f.root.join("huge-claim"), vec![b' '; 16385]).unwrap();
    f.refuses(&["verify", "packed", "huge-claim"], "claim_malformed");
}

#[test]
fn detached_output_stays_outside_bundle_and_replaces_atomically() {
    let f = Fixture::new();
    f.sign();
    let before = std::fs::read(f.root.join("claim")).unwrap();
    for output in ["packed/claim", "packed", "./packed/claim"] {
        f.refuses(
            &["sign", "packed", "--key", "key", "--out", output],
            "path_invalid",
        );
    }
    f.refuses(
        &["sign", "packed", "--key", "missing", "--out", "claim"],
        "io",
    );
    assert_eq!(std::fs::read(f.root.join("claim")).unwrap(), before);
    f.sign();
    assert_eq!(std::fs::read(f.root.join("claim")).unwrap(), before);
    assert!(!std::fs::read_dir(&f.root).unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".claim-")));
}

#[test]
fn detached_sign_refuses_invalid_manifests() {
    let f = Fixture::new();
    for (field, value) in [
        ("schema", serde_json::json!("elastos.capsule/v2")),
        ("schema", serde_json::json!("elastos.capsule/v0")),
        ("version", serde_json::json!("bad")),
        ("role", serde_json::json!(4)),
        ("role", serde_json::json!("bogus")),
        ("name", serde_json::json!("")),
    ] {
        let path = f.root.join("packed/capsule.json");
        let original = std::fs::read(&path).unwrap();
        let mut manifest: serde_json::Value = serde_json::from_slice(&original).unwrap();
        manifest[field] = value;
        std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        f.refuses(&["sign", "packed", "--key", "key"], "claim_malformed");
        std::fs::write(&path, original).unwrap();
    }
    for field in ["name", "version", "role", "schema"] {
        let path = f.root.join("packed/capsule.json");
        let original = std::fs::read(&path).unwrap();
        let mut manifest: serde_json::Value = serde_json::from_slice(&original).unwrap();
        manifest.as_object_mut().unwrap().remove(field);
        std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        f.refuses(&["sign", "packed", "--key", "key"], "claim_malformed");
        std::fs::write(&path, original).unwrap();
    }
}

#[test]
fn detached_bounds_are_inclusive_and_inputs_are_files() {
    let f = Fixture::new();
    std::fs::write(
        f.root.join("key"),
        format!("{}{}", "42".repeat(32), " ".repeat(64)),
    )
    .unwrap();
    f.sign();
    let mut bytes = std::fs::read(f.root.join("claim")).unwrap();
    bytes.resize(16384, b' ');
    std::fs::write(f.root.join("claim"), &bytes).unwrap();
    f.ok(&["verify", "packed", "claim"]);
    for args in [
        vec!["sign", "packed", "--key", "packed"],
        vec!["verify", "packed", "packed"],
    ] {
        f.refuses(&args, "special_file");
    }
    for args in [
        vec!["sign", "packed", "--key", "/"],
        vec!["verify", "packed", "/"],
        vec!["sign", "packed", "--key", "key", "--out", "/"],
    ] {
        f.refuses(&args, "path_invalid");
    }
    assert_eq!(std::fs::read(f.root.join("claim")).unwrap(), bytes);
}
