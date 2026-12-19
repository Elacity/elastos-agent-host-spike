# Capsule kit (draft, roadmap 2.4)

What a capsule built from the photo patterns shares, in one place, so no copy can drift. Used by
`examples/photo-viewer` and `examples/docs-viewer`.

- `PATTERNS.md`: the checklist a new app must meet (kit item A8).
- `KIT-REPORT.md`: what the second viewer needed, and so what is here.
- `SHARED-REPORT.md`: moving the copies here, and what is still copied.
- `CRATE-REPORT.md`: the links become a real crate; what moved, the one photo hash change, what is still copied.

One build and one verify for every capsule:

```bash
examples/capsule-kit/scripts/build.sh examples/docs-viewer
examples/capsule-kit/scripts/verify.sh examples/docs-viewer
```

Both take the capsule folder and refuse one with no `capsule.json` by name. They add no logic: build runs the
capsule's own `build.sh` (or its `repro/build-in-container.sh`, given the capsule folder, or the repository
builder), and verify runs the capsule's `verify.sh`. The three viewers each hash the reference artifact of
their name under `repro/reference/` and compare it with their line in `repro/recorded-hashes.txt` inside that
gate; `repro/recorded_names_test.py` runs each viewer's `verify.sh --recorded-hash-only` path and
requires its successful recorded-hash line. Its falsifier changes each recorded value and requires
the same gate to refuse it. The full viewer gate calls that same hash command before its other checks.

| Item | Where | How a capsule uses it |
|---|---|---|
| A1 Bus v1 guest code | `guest/` (crate `capsule-kit-guest`): the Bus calls and write, refusals and reads, counted reads, the strict input-list parser (`list`), URI check, text checks, image header checks, fake Runtime, WIT glue | A Cargo path dependency (features `wit` for the component, `fake` for its tests; none for a Bus v2 guest). `guest/verify.sh` runs its own tests and falsifiers, and both viewers' `verify.sh` run it |
| A2 host-test harness | `v1-host-test/` (crate `capsule-v1-host-test`) | A dev-dependency of its `host-test/`: `Bridge`, `run`, `admission`, `measure`, `imports_and_exports`. The optional stand-in guard checks the binding and then uses `answer`; `dispatch` is that same guarded Bus function. `run` stays the one runner and copies the loaded capsule id into an armed binding before start |
| A3 build and verify | `scripts/build.sh <capsule-dir>`, `scripts/verify.sh <capsule-dir>`, `scripts/check-manifest.py`, `repro/build-in-container.sh`, `repro/recorded-hashes.txt`, `repro/reference/`, `repro/recorded_hash_gate.py`, `repro/recorded_names_test.py`, `repro/build_entry_test.py` | The two entry points refuse a folder with no `capsule.json` by name, then build through the capsule's own `build.sh` (or its container recipe, given the capsule folder, or the repository builder) and verify through its own `verify.sh`. Each viewer's gate hashes its reference artifact and compares it with its recorded line (photo's also keeps `repro/recorded_hash_test.py`); `recorded_names_test.py`, run by `guest/verify.sh`, executes each viewer gate's hash path, checks its output, and proves a changed record fails; `build_entry_test.py` checks the container fallback's argument without a container |
| A4 mutation runner | `falsify/falsify_kit.py` | Its falsify scripts keep their cases and import the runner; a case can declare its complete failing set, and then the whole file is checked so an undeclared failing test cannot hide |
| A5 page kit | `surface/test-kit.mjs`, `surface/stand-in.mjs`, `surface/docs-render.js` (the one owner of the docs-model block renderer), `surface/page-client.js` (the one owner of `launchToken` and `pageClient`) | Its page tests import the fakes; its browser smoke runs on the stand-in; a page that draws the docs model ships a byte-identical copy of `docs-render.js` in its `browser/` folder. The docs build also copies `page-client.js` to `surface/browser/page-client.js`. The archive build copies `page-client.js` to `surface/browser/page-client.js`; named drift tests pin these copies |
| A6 pack and bundle test helpers | the bundle tool, `examples/photo-viewer/bundle` (`capsule-bundle pack`, `capsule_bundle::testing`) | Its bundle test packs and admits its closures |
| A7 Bus v2 test support | the Bus v2 proof, `examples/bus2-proof` (`host`, `host/tests/common`, `guests/busy`) | Its Bus v2 tests use the proof's host, helpers and busy guest as they are |
| A8 checklist | `PATTERNS.md` | - |

A6 and A7 stay where their one source already is: the bundle tool and the Bus v2 proof are each the only copy,
used directly, so nothing moved.

`scripts/build_input.py` constructs offline Cargo inputs for the next kit builder (Python 3.11+, POSIX).
Call `prepare(spec, repo, work_dir, rustc_verbose, target)` with the selected compiler's full
`rustc -vV` output and target. It returns `(src_dir, env, cargo_cmd)` or raises `Refusal(code)`.
Run `cargo_cmd` with `cwd=src_dir` and the returned environment. The caller owns `work_dir` and
removes it after use, including after a refusal. Keep the spec outside the source repository.

The strict spec has `revision` (the full 40-hex HEAD commit), `rustc_verbose` (the full output,
including LLVM and host), `target`, `source_closure: [{path, sha256}]` (sorted, unique, every
committed file), and `dependencies: {sha256, packages}`. `sha256` binds the root
`Cargo.lock`; `packages` contains its exact package tables, including transitive dependencies.
Only path dependencies inside the exported tree are allowed. Any lockfile package with a
`source` field receives `unsupported_dependency_source`, including registry, git and sparse sources.
Vendored dependencies return in a later slice that pins every vendored file by hash.
The lockfile belongs at `<src_dir>/Cargo.lock`; any other case-insensitive `Cargo.lock` name
receives `stray_lockfile`. A `workspace` field under `[package]` in any manifest receives
`workspace_redirect`. Targets are `wasm32-unknown-unknown`, `wasm32-wasip1` and `wasm32-wasip2`;
the caller's target must match the spec (`unpinned_target`).

The export uses Git tree objects and blob bytes, so Git export attributes and ignored files have
no effect on the build. It accepts regular files up to 16 MiB each, 4096 files and 128 MiB total.
It refuses symbolic links and submodules (`unsupported_tree_entry`), case-folded file or directory
collisions (`case_collision`), Cargo configuration anywhere in the tree (`forbidden_cargo_config`),
and toolchain overrides that differ from the pin (`unpinned_compiler`). Ancestor Cargo manifests,
Cargo configuration and toolchain files receive `ancestor_build_config`. Each build needs a fresh
output directory (`work_dir_exists`). Git worktree redirection, sparse settings and filters receive
`invalid_repository`; modified, staged, untracked or index-hidden source receives `dirty_source`.
A different HEAD receives `unpinned_revision`. Ignored files stay outside the export.

Cargo paths resolve within the export (`external_path_dependency`). Paths with globs and `..`
receive the same refusal, including globs that can match zero directories. TOML syntax, encoding
and table type errors receive `malformed_toml`. Schema errors receive `invalid_spec` or
`unknown_field`; closure, lock and package drift receive `source_closure_mismatch`,
`dependency_lock_mismatch` and `unlisted_dependency`. Bad caller argument types raise `TypeError`;
filesystem failures receive `invalid_input`. Invalid exported paths receive `invalid_path`, export
limits receive `export_limit`, and target drift receives `unpinned_target`.

The environment allows only the operator's `PATH` and rustup's toolchain home, then supplies private
Home, temporary, Cargo and target directories, the pinned `RUSTUP_TOOLCHAIN`, `RUSTUP_AUTO_INSTALL=0`,
fixed locale and epoch, `TZ=UTC`, and disabled incremental compilation. The operator selects the
observed compiler through `PATH`. The toolchain home is `RUSTUP_HOME` when exported, otherwise rustup's
default `$HOME/.rustup`, read before Home is replaced; a missing or relative home receives
`toolchain_home_missing` before anything is created in the work directory.
Cargo runs with `--locked --offline`; the generated configuration also sets offline mode.
Its `[build] rustflags` remap the source, Cargo home, Home, target, temporary and compiler sysroot paths to
`/src`, `/cargo`, `/home`, `/target`, `/tmp` and `/rust` for reproducible output.
Run tests with `python3 -I -B examples/capsule-kit/scripts/build_input_test.py`.
The tests include dirty-source and compiler refusal plants plus real offline Cargo metadata and two-directory Wasm builds.
The build test checks identical bytes and absence of work directory paths; it skips only when
the `wasm32-unknown-unknown` target has no installed `libcore-*.rlib`.
`examples/capsule-kit/guest/verify.sh` runs them as part of the shared viewer gate.

`scripts/build_run.py` runs the pinned path-only build and returns `(artifact_path, sha256)`.
Call `run(spec, repo, work_dir, target)`, or use the CLI:

```sh
# A stock rustup install needs no RUSTUP_HOME: the runner reads $HOME/.rustup before it replaces HOME.
python3 -I -B examples/capsule-kit/scripts/build_run.py spec.json /path/to/repo /path/to/fresh-work wasm32-unknown-unknown
```

The CLI prints `<sha256>  <artifact_path>`. The caller owns removal of the work directory
on success and refusal. The runner validates the spec fields and compiler pin, then probes
OS isolation before observing the compiler or exporting source. macOS uses
`/usr/bin/sandbox-exec` with `(deny network*)`; Linux uses
an absolute system `unshare` with a new network namespace and user mapping (root may use
a network namespace alone). The wrapper isolates compiler observation and the full Cargo
process tree. This is a network boundary; the build keeps the operator's filesystem access.
The compiler observation uses the same cleared environment as the prepared build.
Installed compiler and target inputs must already exist. Path dependencies need an empty
Cargo home and the committed lockfile; the runner downloads nothing.

Isolation absence or probe failure receives `network_isolation_unavailable`. Compiler
pin parsing and observation errors receive `unpinned_compiler`. Cargo errors and timeout
receive `build_failed`, with a UTF-8-safe stderr tail of at most 4096 bytes when available.
A concurrent reader drains stderr into a bounded buffer.
The runner terminates the owned process group on timeout. Exactly one direct `.wasm` file
in the target profile directory is required: zero receives `missing_artifact`, several receive
`multiple_artifacts`, and a symlink or irregular artifact receives `invalid_artifact`.
Input refusals from `build_input.py` retain their codes. The CLI exits 1 with `refused: <code>`;
bad JSON (including excessive nesting) or an oversized spec receives `invalid_spec`.
An invalid input path, including a symlink loop, receives `invalid_input` on Python 3.11, 3.12 and 3.13
(3.13's `Path.resolve()` no longer raises on a loop, so both scripts test for `ELOOP` first); bad
argument count exits 2.

Run `python3 -I -B examples/capsule-kit/scripts/build_run_test.py` with Python 3.11+.
The real tests require installed Rust 1.95.0 and the `wasm32-unknown-unknown` target.
Acceptance builds a committed path dependency from an empty
Cargo home, then requires a build-script marker before checking that the script cannot
reach a live host TCP listener. The real tests skip with a stated reason only when an
independent host probe finds OS isolation unavailable. Where that probe succeeds, runner
isolation failures and missing Rust or target inputs fail the tests. The runner itself
refuses with `network_isolation_unavailable` when isolation is unavailable; unit tests
cover this refusal. Linux selection and probe refusal paths also have unit tests; real
namespace acceptance requires running the suite on Linux.


`scripts/release.py` builds a pinned component, packs it, signs its CID with the given
key file, and verifies the detached claim before publishing a new output directory:

```sh
python3 -I -B examples/capsule-kit/scripts/release.py spec.json /path/to/repo /path/to/fresh-work wasm32-unknown-unknown /path/to/capsule --key /path/to/key --out /path/to/new-release
```

The capsule folder supplies `capsule.json` with a relative `.wasm` entrypoint. The command
stages that manifest and the built Wasm in a private temporary directory; the source
capsule folder stays unchanged. It checks the Wasm digest and checks that pack and verify
return the same CID. The bundle tool runs through Cargo with `--locked --offline` and an
explicit manifest path. The signing tool reads the key at the supplied path.

Success prints the bundle path, CID, and detached claim path on three lines. The output
folder contains `bundle/` and `claim.json`. An existing output is refused. Each failed
stage exits 1 with `refused: <stage>_failed: <code>` and removes staged output; usage
errors exit 2. The caller owns the build work directory and removes it after use.

Run `python3 -I -B examples/capsule-kit/scripts/release_test.py` with Python 3.11+.
Integration tests use the real offline bundle CLI and a fixture build result. The full
CLI test also uses the network-isolated build; it skips with a stated reason only when
an independent host probe finds OS isolation unavailable (as on a Mac inside a nested
sandbox), and runs on a host Mac and on Linux with network namespaces available. Fixture keys and all test directories are removed after each test.

The CTO reruns the full CLI test on the host Mac when the sandbox skips it.

### macOS/Linux CID parity gate

The CTO builds the same release with `release.py` on the Mac and a Linux host,
using a separate spec for each host. The specs must have identical `revision`,
`target`, `source_closure`, and `dependencies`, and identical compiler `release`,
`commit-hash`, and `LLVM version`. Each host supplies its own `rustc_verbose` from
`rustc -vV`; only the `host:` line differs. `build_input.py` pins the full
`rustc -vV` output for each host. Copy one release output next to the other,
keeping each `bundle/` and `claim.json` together, then run:

```sh
python3 -I -B examples/capsule-kit/scripts/parity.py /physical/path/mac-release /physical/path/linux-release
```

Use physical paths on macOS (`pwd -P`); temporary paths can resolve under
`/private/tmp` or `/private/var` because `/tmp` and `/var` are system symlinks.
The gate compares every canonical closure entry, including `capsule.json`, then
compares CIDs and verifies both detached claims. Signing keys can differ.
Success prints the common CID and exits 0. A difference prints the first differing
file entry and `refused: listing_mismatch`; CID differences receive `cid_mismatch`,
and missing release paths receive `refused: missing_release: <path>`. Each refusal exits 1.
The CTO runs and records the two-host proof by hand on this Mac and a Linux test VM.
Run the local gate tests with `python3 -I -B examples/capsule-kit/scripts/parity_test.py`.
