# ElastOS Rust workspace

This directory contains the Cargo workspace for the Runtime libraries, the
`elastos` host binary, and the Rust capsules maintained with them. For
installation and product use, start with the repository
[README](../README.md).

Run Cargo workspace commands from this directory. From the repository root:

```bash
cd elastos
```

When running Cargo from the repository root, pass
`--manifest-path elastos/Cargo.toml`.

## Requirements

- Rust 1.95.0, pinned by the repository's
  [`rust-toolchain.toml`](../rust-toolchain.toml)
- Git
- Linux 6.2 or newer (Landlock ABI 3). Kernels from Linux 5.13 through 6.1 (Landlock ABI 1 and 2), including Debian 12 and Jetson images on those kernels, are refused by name.
- On macOS, a root swapped before the allow-list re-check starts nothing. After that check, `sandbox-exec` resolves each path by name, so a process of the same user can still replace a root in the gap. A symlink at that path does not grant its target. A real directory swapped onto the path is readable, including a file the same user moved into it. `identity/device.key` is not under any allowed root, and that path stays unread. The metadata literals are `file-read-metadata` on the data directory and its ancestors, and `current_dir` adds no Seatbelt rule; neither is re-opened with the roots.
- The signed binary is the authority against a file in the data folder (`capsules/<key>/capsule.json`). An owner who installs another signed source is outside this check.

Platform requirements depend on the code path. Linux/crosvm microVM work
requires Linux and KVM. macOS source staging uses VZ; see the
[Mac runbook](../docs/MAC.md).

## Build

```bash
cargo build --workspace --release
./target/release/elastos --help
```

The `elastos-server` package produces the `elastos` binary.

## Navigate the code

- [`Cargo.toml`](Cargo.toml) is the source of truth for workspace members and
  shared Rust settings.
- [`crates/`](crates/) contains the Runtime libraries and the `elastos-server`
  host package.
- [`capsules/`](capsules/) contains the Rust capsules included in this
  workspace.
- [`tools/`](tools/) contains standalone Rust and JavaScript utilities. They are
  not built by `cargo build --workspace`; use each tool's own manifest or
  package file.
- [`wit/`](wit/) contains the checked-in ElastOS Bus interface.

## Testing

```bash
cargo test --workspace
cargo test -p elastos-runtime
```

From the repository root, `just test` runs both the Runtime workspace and the
own-workspace capsule suites, preparing the required provider binaries first.
Use `just test-elastos`, `just test-capsules` or `just test-crate <crate>` for
narrow checks. `just verify` adds the source, lint and contract gates; a plain
`cargo test --workspace` covers only this workspace.

## Core size budget

The trusted core is `crates/elastos-runtime`. The goal is about 10,000 lines of
code: small enough to review in full and to put on a chip, with everything
else in capsules. [`CORE-BUDGET`](CORE-BUDGET) holds the base number.
`core-budget.d/<slug>.toml` files add a `delta` and a reason. The enforced
limit is the base plus those deltas. The `core-size` CI job fails above that
sum, or more than 50 lines below it. From the repository root:

```bash
python3 scripts/core-size.py           # the table
python3 scripts/core-size.py --check   # against the budget
```

Only code counts. Tests are left out: files only test code reaches (the
counter follows the module tree and `include!` from `src/lib.rs`, whatever the
files are named or where they sit), files under `tests/` that production does
not reach, and items behind a cfg that can hold only in tests, such as
`#[cfg(test)]` or `#[cfg(all(test, unix))]`. So are lines holding only
comments, and blank lines. A line with any production code on it is code,
wherever its comments or test items sit. Where the counter cannot tell, it
refuses and exits 2 naming the file and line: a test cfg on a match arm,
statement, call argument or tuple field (test struct fields and enum variants
are counted), a file the module tree does not reach, a module declared in a
function body or macro, an `include!` of a computed path, an `include!` or
`#[path]` that is not a plain relative ASCII path (no escapes, no `..`), a raw
identifier such as `r#include`, a Cargo.toml target not written as a plain
`[lib]` or `[[bin]]` table, or a cfg_attr that sets cfg or path. To grow the
core, add `core-budget.d/<slug>.toml` in the same pull request, with the line
delta and a reason, so reviewers see the growth. Two pull requests that add
different files do not edit this base number. The budget ratchets down: when
the core falls more than 50 lines below the sum, the check fails until the
same pull request records a negative delta (or lowers the base) to the new
count, so freed room cannot be spent again. Until the M1 hardening pass the
CI job runs with
`CORE_BUDGET_MODE=advisory`, which turns a failed verdict into a warning; it
then flips to `enforce`, which fails the job (refusals fail it in both modes).

## Related documentation

- [Architecture](../docs/ARCHITECTURE.md)
- [Command matrix](../docs/COMMAND_MATRIX.md)
- [Changelog](CHANGELOG.md)
