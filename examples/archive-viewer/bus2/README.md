# Archive Manager (Bus v2 sealed component, slice 1)

This folder holds the sealed Bus v2 (`elastos:bus@2.0.0`, world `product-capsule-v2`) guest component and proof-host test harness for Archive Manager.

## What is here

- `guests/archive/`: the `archive-bus2-guest` WebAssembly component (`role: app`, read-only, no network, no `agent`, no `access`). It reuses the ZIP and ustar tar core in `examples/archive-viewer` (`default-features = false`, no Bus v1 bindings, no parser copy), reads one archive by grant through `providers.invoke`, feeds those bytes through the `archive-viewer` counted offset/length read window, and renders the listing as typed Bus v2 UI blocks (`Heading`, `Paragraph`, `List`; no HTML) within `elastos-frame-rules` bounds.
- `guests/archive/capsule.json`: the Bus v2 component manifest pinned to `elastos/wit-bus-v2/elastos-bus-v2.wit` (`wit_world_sha256`).
- `host-test/`: integration tests using the Bus v2 proof host (`examples/bus2-proof/host`) that check Bus v2 import admission, manifest validation, granted ZIP and tar listings, missing-grant `Denied` refusal with nothing rendered, corrupt-archive refusal with reason shown and no entries, blocked path/control-character entries, oversize/growing reads, and host frame-cap truncation.
- `Cargo.lock` and `rust-toolchain.toml`: offline lockfile (using only package versions already present in `examples/docs-viewer/bus2/Cargo.lock`) pinned to Rust 1.95.0 for Wasmtime 48.0.11.

## Build and test (offline)

Run all commands from this folder (`examples/archive-viewer/bus2`) so `rustup` selects `rust-toolchain.toml`:

```bash
cd examples/archive-viewer/bus2

# Red-first check: before building the wasm guest, host tests fail on the missing guest module.
cargo test --locked --offline -p archive-bus2-host-test

# Build the Bus v2 guest core module for wasm32.
cargo build --locked --offline --release --target wasm32-unknown-unknown -p archive-bus2-guest

# Format and lint (host and wasm32).
cargo fmt --all -- --check
cargo clippy --locked --offline -p archive-bus2-guest --all-targets -- -D warnings
cargo clippy --locked --offline -p archive-bus2-host-test --all-targets -- -D warnings
cargo clippy --locked --offline --release --target wasm32-unknown-unknown -p archive-bus2-guest -- -D warnings

# Run guest unit tests (validated against the host UI validator) and host integration tests.
cargo test --locked --offline -p archive-bus2-guest --lib -- --nocapture
cargo test --locked --offline -p archive-bus2-host-test -- --nocapture
```

## What slice 2 will do

After the Documents Bus v2 pattern (AP5) merges, slice 2 will:

- wire Archive Manager into Home as a signed Bus v2 capsule;
- add native Bus v2 offset/length range reads if needed for archives larger than the single-read cap;
- replace and remove the legacy web-projection version under `capsules/archive-manager/`.
