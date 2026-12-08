# Documents component identity

The builder stages local dependencies under one workspace root before Cargo
compiles the component. This makes Cargo source identities independent of the
checkout location. The pinned compiler is `rustc 1.95.0 (59807616e 2026-04-14)`.
The build host still affects the component's executable bytes. The parity gate
therefore selects a complete digest and byte length by the `rustc -vV` host
triple and refuses hosts without complete measurements.

## Identity record

| Build | Compiler host | SHA-256 | Bytes | Evidence state |
|---|---|---|---|---|
| Previous package-root builder | Original recorded host unspecified | `24e37cb4796bd59af6d5fe69c87def4a298a17716b558babe86a748bef53ee4b` | 129744 | Historical pin |
| Previous package-root builder | `aarch64-apple-darwin` | `12e8d89b4297841397e863fb82475c90d521307f1d34018ffcdfb07b44d85675` | 130087 | CTO measurement (shows host dependence predates the staged builder) |
| Previous package-root builder | `x86_64-unknown-linux-gnu` | `aeaf8943f95130bd7f81fdf608c8929ff8861720cb79989767dc362bb2bcbe3c` | 130087 | CTO measurement |
| Staged builder | `aarch64-apple-darwin` | `b478f58990152b6812d210ae8104a97aa71a9dcbbb6259c9caa6dd5c6159083c` | 129363 | Two clean target directories match on macOS arm64 |
| Staged builder | `x86_64-unknown-linux-gnu` | `353b2341726908d56e188e4ce044e1e451fc9fcc68d3a78c6ce97c13761374a2` | 129740 | CTO: two runs on ROG (WSL Ubuntu x86_64, glibc) at 7d1c52d28 |
| Staged builder | `aarch64-unknown-linux-gnu` | `17fadc3e585ad55ff65635687999619be253d6027f4ae11f50d0fffdf97c7823` | 129952 | CTO: two builds on lima1 (Ubuntu arm64 VM, glibc) at 7d1c52d28 |

This is a re-pin, not the same Documents component as before. On every
measured host the staged builder's bytes differ from the previous
package-root builder's bytes. The change comes from placing path dependencies
under one Cargo workspace root, which changes Cargo source identities and so
the compiled code; the pinned 1.95.0 metadata changes executable sections (see
below). Release and Source Home builds also differ by design on hosts other
than Linux x86_64: every release worker packages the one canonical Linux x86_64
build, while Source Home builds that host's pinned bytes.

Host independence remains an acceptance gate; this change records per-host
identities instead of claiming one identity for all hosts. All three hosts now
have complete measurements in the parity table. The staged macOS digest
recorded earlier is kept by this correction. The `cli-home` and `cli-control` builds on
macOS arm64 each produced the recorded digest and 129363 bytes from separate
fresh target directories with the pinned compiler.

## Metadata diagnosis

A clean Mac build with an extra `-C metadata=probe` in
`CARGO_ENCODED_RUSTFLAGS` changes core section IDs 3 (function), 9 (element),
10 (code), and 11 (data). IDs 1, 2, 4, 5, 6, 7 and the custom section named
`component-type:wit-bindgen:0.60.0:elastos:bus@2.0.0:product-capsule-v2:encoded world`
match. The differing section payload lengths are:

| Core section ID | Normal bytes | Probe bytes |
|---|---|---|
| 3 | 235 | 235 |
| 9 | 96 | 96 |
| 10 | 108306 | 108517 |
| 11 | 12294 | 12294 |

The release profile already uses `strip = true`. Removing custom sections
cannot remove the observed executable differences. After componentization,
only the first embedded core module (outer component section ID 1) differs;
its sections 3, 9, 10 and 11 retain those differences. All other outer and
recursive section payloads match. Both probe components pass Bus v2
validation through the shared encoder.

A separate compiler probe of the same crate produces three different symbol
hashes with `-C metadata=a`, `-C metadata=a -C metadata=b`, and
`-C metadata=b`. The supported metadata flag adds to Cargo's metadata rather
than replacing it. Path remaps and a metadata suffix therefore cannot erase
the existing Cargo identity. These probes demonstrate metadata sensitivity;
they do not establish the full cause of every cross-host difference. The
builder keeps its encoding, section contents, and Cargo lockfiles unchanged.

Documents has a universal (`"*"`) asset in `components.json`. Release archive
merging requires identical universal assets from all workers. The Linux x86_64
`universal-components` release job builds all compiled universal components once.
It publishes a source-bound manifest and exposes its SHA-256 and artifact name
as job outputs. Mac and both Linux workers verify that independent digest,
source identity, compiler and capsule contracts before packaging the same bytes
for N. N+1 retains N's support archives. The merge gate continues to require
byte-identical universal assets. Local and CI builds retain the per-host parity
pins above. Release acceptance includes the real workflow's `validate-inputs`
result for all three platforms.

## Reproduction

Use the repository's heavy-build lease. With the pinned compiler installed:

```sh
cargo fetch --locked --manifest-path capsules/documents/Cargo.toml
cargo fetch --locked --manifest-path elastos/tools/componentize/Cargo.toml
(cd elastos && cargo build --locked -p elastos-server --bin elastos)
python3 scripts/build-component-parity-test.py --runtime elastos/target/debug/elastos
```

The parity command builds six fresh components through the CLI and shell
entry points in separate source locations. Each CLI invocation uses a fresh
target directory. It checks both the selected host's SHA-256 and byte length.
An unmeasured host fails before it starts a component build. After recording
that host's complete measurement, run the same command on that host.

To reproduce the metadata probe, run two clean `cargo build --locked --lib
--target wasm32-unknown-unknown --release --manifest-path
capsules/documents/Cargo.toml` builds with identical path remaps, separate
`CARGO_TARGET_DIR` values, and `CARGO_INCREMENTAL=0`. Add the two arguments
`-C` and `metadata=probe` (separated by byte `0x1f`) to
`CARGO_ENCODED_RUSTFLAGS` for the second build. Compare each section payload
of `wasm32-unknown-unknown/release/documents.wasm`, then componentize both
cores with `elastos/tools/componentize` and compare their embedded modules.
