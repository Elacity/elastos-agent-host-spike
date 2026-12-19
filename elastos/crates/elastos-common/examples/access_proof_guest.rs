//! From the Rust workspace, build and run the verifier on the capsule target:
//! ```sh
//! cargo build --offline -p elastos-common --example access_proof_guest --target wasm32-unknown-unknown
//! node -e 'const fs = require("node:fs"); const wasm = new WebAssembly.Module(fs.readFileSync(process.argv[1])); new WebAssembly.Instance(wasm).exports.check_access_proof()' target/wasm32-unknown-unknown/debug/examples/access_proof_guest.wasm
//! ```

use elastos_common::access_proof::{verify, AccessProof, AccessProofError};

#[cfg_attr(target_arch = "wasm32", unsafe(no_mangle))]
pub extern "C" fn check_access_proof() {
    // Ed25519 vector generated with Node crypto from the disposable seed
    // [0x55; 32] and independently assembled v1 canonical bytes.
    let signer = "did:key:z6Mksp9sfVKVpWAi43niHLXfGQ5NdCTEoiycLmrLPehquVqK";
    let signature = hex::decode(concat!(
        "1c9c853d87f6ffb3e96d0c04328e3e0b431a9f095dcc16e26d7ca92a683e86e76",
        "4ddd4a9cd827b7d021fd8fd966e05b25c8f49e4ace86f39c821f35fc39adc03",
    ))
    .unwrap();
    let mut proof = AccessProof {
        item_id: "ab".into(),
        holder_did: "cd".into(),
        block: 77,
        session: "sess".into(),
        expires_at: 2_000,
        signer_did: signer.into(),
    };
    let check =
        |proof: &AccessProof| verify(proof, &signature, &[signer], "ab", "cd", "sess", 1_999);
    assert_eq!(check(&proof), Ok(()));
    proof.block += 1;
    assert_eq!(check(&proof), Err(AccessProofError::InvalidSignature));
}

fn main() {
    check_access_proof();
}
