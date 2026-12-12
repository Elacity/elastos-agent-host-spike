# Archive Manager (Bus v2 sealed component, slice 1)

This folder holds the sealed Bus v2 (`elastos:bus@2.0.0`, world `product-capsule-v2`) guest component and proof-host test harness for Archive Manager.

## What is here

- `guests/archive/`: the `archive-bus2-guest` WebAssembly component (`role: app`, read-only, no network, no `agent`, no `access`). It reads one archive by grant through `providers.invoke`, drops those bytes, and asks `archive-parser` to list them. It renders the codec as typed Bus v2 UI blocks (`Heading`, `Paragraph`, `List`; no HTML) within `elastos-frame-rules` bounds. `archive-viewer` stays `default-features = false` here, so this component does not link the ZIP or ustar parser.
- `guests/archive-parser/`: the `archive-parser` core module. It has no imports. The host places the archive above the module's initial pages and calls `parse`. The module lists that archive through the shared ZIP and ustar core and writes a version-1 codec.
- `guests/archive/capsule.json`: the Bus v2 component manifest pinned to `elastos/wit-bus-v2/elastos-bus-v2.wit` (`wit_world_sha256`).
- `host-test/`: integration tests using the Bus v2 proof host (`examples/bus2-proof/host`) that check sealed Bus v2 core-module and component import admission (refusing any Bus v1 or foreign import), manifest validation, granted ZIP and tar listings, missing-grant `Denied` refusal with nothing rendered, corrupt-archive refusal with reason shown and no entries, malformed object URI refusal without a grant, blocked path/control-character entries, oversize/growing reads, and host frame-cap truncation.
- `.cargo/config.toml`: sets `build-dir = "target"` so this Bus v2 workspace's intermediate artifacts stay under `examples/archive-viewer/bus2/target` and never touch the repo's shared `target-build` directory (preventing `archive-bus2-guest` from linking a Bus v1 `libarchive_viewer.rlib` left by `examples/archive-viewer`).
- `Cargo.lock` and `rust-toolchain.toml`: offline lockfile (using only package versions already present in `examples/docs-viewer/bus2/Cargo.lock`) pinned to Rust 1.95.0 for Wasmtime 48.0.11.

## Build and test (offline)

Run all commands from this folder (`examples/archive-viewer/bus2`) so `rustup` selects `rust-toolchain.toml` and Cargo loads `.cargo/config.toml` (`build-dir = "target"`, isolated from `<repo>/target-build`):

```bash
cd examples/archive-viewer/bus2

# Red-first check: before building the wasm guest, host tests fail on the missing guest module.
cargo test --locked --offline -p archive-bus2-host-test

# Build both core modules. The host test reads archive_parser.wasm.
cargo build --locked --offline --release --target wasm32-unknown-unknown -p archive-bus2-guest -p archive-parser

# Format and lint (host and wasm32).
cargo fmt --all -- --check
cargo clippy --locked --offline -p archive-bus2-guest --all-targets -- -D warnings
cargo clippy --locked --offline -p archive-parser --all-targets -- -D warnings
cargo clippy --locked --offline -p archive-bus2-host-test --all-targets -- -D warnings
cargo clippy --locked --offline --release --target wasm32-unknown-unknown -p archive-bus2-guest -- -D warnings
cargo clippy --locked --offline --release --target wasm32-unknown-unknown -p archive-parser -- -D warnings

# Run guest unit tests (validated against the host UI validator), the parser, and host integration tests.
cargo test --locked --offline -p archive-bus2-guest --lib -- --nocapture
cargo test --locked --offline -p archive-parser --lib -- --nocapture
cargo test --locked --offline -p archive-bus2-host-test -- --nocapture
```

## What slice 2 will do

After the Documents Bus v2 pattern (AP5) merges, slice 2 will:

- wire Archive Manager into Home as a signed Bus v2 capsule;
- add native Bus v2 offset/length range reads if needed for archives larger than the single-read cap;
- replace and remove the legacy web-projection version under `capsules/archive-manager/`.
