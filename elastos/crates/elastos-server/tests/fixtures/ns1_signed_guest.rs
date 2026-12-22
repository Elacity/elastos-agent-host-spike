use super::did_guest;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use wasm_encoder::Encode;

pub fn write(folder: &Path, key: &SigningKey, did: &str, tamper: bool) {
    let manifest = json!({
        "schema":"elastos.capsule/v1", "name":"did-guest", "version":"0.1.0",
        "role":"app", "type":"wasm", "runtime_abi":"elastos.component/v1",
        "execution":"component", "projections":["cli"], "entrypoint":"guest.wasm",
        "wit_interfaces":{
            "elastos:core@0.1":elastos_common::wit_interface_sha256("elastos:core@0.1").unwrap(),
            "elastos:ui@0.2":elastos_common::wit_interface_sha256("elastos:ui@0.2").unwrap()
        },
        "asks":[{"resource":"localhost://did/*","actions":["execute"]}]
    });
    fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
    let sign = |domain: &[u8], payload: &[u8]| {
        let digest = Sha256::new()
            .chain_update(domain)
            .chain_update([0])
            .chain_update(payload);
        hex::encode(key.sign(&digest.finalize()).to_bytes())
    };
    let wasm = did_guest::wasm(true);
    let record = json!({
        "creator_did":did, "dependencies":[], "module_sha256":hex::encode(Sha256::digest(&wasm)),
        "name":"did-guest", "schema":"elastos.module.v1"
    });
    let signature = if tamper {
        "00".repeat(64)
    } else {
        sign(b"elastos.module.v1", &serde_json::to_vec(&record).unwrap())
    };
    let mut bytes = wasm;
    let mut signed = record;
    signed["signature"] = json!(signature);
    bytes.push(0);
    wasm_encoder::CustomSection {
        name: "elastos.module.v1".into(),
        data: serde_json::to_vec(&signed).unwrap().into(),
    }
    .encode(&mut bytes);
    fs::write(folder.join("guest.wasm"), bytes).unwrap();
}
