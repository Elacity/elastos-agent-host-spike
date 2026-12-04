// Offline evidence adapter: inject existing provider operations; export pending evidence only.
use serde_json::{json, Value};

// Slice 3 count-3 golden commitment; receipt bodies stay with the batch tests.
pub const FIXTURE_ROOT: [u8; 32] = [
    0x96, 0x28, 0x2e, 0x2b, 0x5b, 0x6a, 0x79, 0xad, 0xe5, 0x12, 0x89, 0x07, 0x0e, 0xe7, 0xc4, 0x82,
    0xae, 0xac, 0x06, 0xab, 0x2d, 0xfe, 0xe7, 0x58, 0x02, 0xc4, 0x11, 0x92, 0x72, 0x81, 0x66, 0x0d,
];

pub fn prepare(
    count: u32,
    root: &[u8; 32],
    sender: &str,
    invoke: impl FnOnce(Value) -> Value,
) -> Result<Value, String> {
    if !(1..=256).contains(&count) {
        return Err("play batch count outside 1..=256".into());
    }
    let encode = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let mut bytes = b"ELASTOS_PLAY_BATCH_V1\0".to_vec();
    bytes.extend(count.to_be_bytes());
    bytes.extend(root);
    let data = format!("0x{}", encode(&bytes));
    let intent = invoke(
        json!({"op": "prepare_transaction", "network": "esc-testnet",
        "from": sender, "to": sender, "value": "0x0", "data": data}),
    );
    let expected = json!({"chain_id": 21, "from": sender, "to": sender,
        "value": "0x0", "data": data});
    let expected = expected.as_object().unwrap();
    if expected.iter().any(|(key, value)| intent[key] != *value) {
        return Err("play batch intent mismatch".into());
    }
    let gas = intent["gas_limit"]
        .as_str()
        .and_then(|s| s.strip_prefix("0x"))
        .and_then(|s| u64::from_str_radix(s, 16).ok())
        .unwrap_or(0);
    let intrinsic = bytes
        .iter()
        .fold(21000, |gas, b| gas + if *b == 0 { 4 } else { 16 });
    if gas < intrinsic {
        return Err("play batch calldata gas is insufficient".into());
    }
    Ok(json!({"state": "pending", "count": count, "root": encode(root), "intent": intent}))
}
