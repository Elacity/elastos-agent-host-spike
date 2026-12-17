# SEC-ENC unit 1 acceptance note

`EnclaveKey` in `elastos/crates/elastos-server/src/enclave/key.rs` keeps the key's only long-lived storage in one locked page. `Drop` wipes that page.

One SHA-256 computation of the key id can leave transient copies in the `sha2` crate's internal compression buffer on the stack and in CPU registers. No library-level hash can rule those copies out. That residual risk is accepted. Unit 1 does not rewrite SHA-256 and does not zero the stack.
