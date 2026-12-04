//! The workspace's compiled test gate exercises the custodian with the real CLI.
use std::{path::Path, process::Command};

#[test]
fn release_signing_uses_the_compiled_bundle_cid() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    for script in [
        "release-signer-test.py",
        "release-platform-input-test.py",
        "release-fixture-records-test.py",
    ] {
        let status = Command::new("python3")
            .args(["-I", "-S"])
            .arg(root.join("scripts").join(script))
            .env(
                "ELASTOS_REAL_BUNDLE_CID_BIN",
                env!("CARGO_BIN_EXE_bundle-cid"),
            )
            .status()
            .expect("run release signing tests");
        assert!(
            status.success(),
            "{script} failed with the compiled bundle-cid"
        );
    }
}
