//! From the Rust workspace, build and run the verifier on the capsule target:
//! ```sh
//! cargo build --offline -p elastos-common --example access_proof_guest --target wasm32-unknown-unknown
//! node -e 'const fs = require("node:fs"); const wasm = new WebAssembly.Module(fs.readFileSync(process.argv[1])); new WebAssembly.Instance(wasm).exports.check_access_proof()' target/wasm32-unknown-unknown/debug/examples/access_proof_guest.wasm
//! ```

use elastos_common::access_proof::{verify, AccessProof, AccessProofChallenge, AccessProofError};

#[cfg_attr(target_arch = "wasm32", unsafe(no_mangle))]
pub extern "C" fn check_access_proof() {
    // Ed25519 vector generated with the in-crate strict signer from the
    // disposable seed [0x55; 32] over v1 canonical bytes that include a
    // length-prefixed 32-byte nonce of 0xAB.
    let signer = "did:key:z6Mksp9sfVKVpWAi43niHLXfGQ5NdCTEoiycLmrLPehquVqK";
    let nonce = [0xABu8; 32];
    let signature = hex::decode(concat!(
        "66f41b82096c5911f16c7562a14f230eae8a65900d519ad763fd780c18a0d0b5",
        "9f9dd5c6d148f10412eee170ac491bda3e4697c7848f2f5357088e0ea2cad403",
    ))
    .unwrap();
    let mut proof = AccessProof {
        item_id: "ab".into(),
        holder_did: "cd".into(),
        block: 77,
        session: "sess".into(),
        expires_at: 2_000,
        signer_did: signer.into(),
        nonce: nonce.to_vec(),
    };
    let trusted = [signer];
    let check = |proof: &AccessProof| {
        verify(
            proof,
            &signature,
            &AccessProofChallenge {
                trusted_signer_dids: &trusted,
                expected_item_id: "ab",
                expected_holder_did: "cd",
                expected_session: "sess",
                expected_nonce: &nonce,
                now_unix_secs: 1_999,
            },
        )
    };
    assert_eq!(check(&proof), Ok(()));
    proof.block += 1;
    assert_eq!(check(&proof), Err(AccessProofError::InvalidSignature));
}

fn main() {
    check_access_proof();
}
