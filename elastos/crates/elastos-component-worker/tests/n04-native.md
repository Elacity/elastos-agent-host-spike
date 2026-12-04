# Native async worker feasibility probe

The executed worker has a fresh address space and receives authorized data only.
The fixed trusted pre-exec launcher can transiently inherit Home pages after fork,
with core dumps suppressed and zero guest input. This fixture uses the S1 launch
boundary, with the Worker identity and zero application rights. It adds test
code plus an explicit native-fixture feature. Ordinary Runtime unit tests keep
their existing fixture requirements. Home keeps the production runner until the later execution slices.

`async_engine_probe` uses the Bus v2 engine settings, an epoch thread, a compiler
thread and a runner thread with a current-thread Tokio executor. The executor
uses task scheduling only; its I/O and timer drivers stay disabled. The epoch
thread uses a deadline-checked timed park, using the existing Linux futex wait
policy in place of nanosleep. Tokio `rt` supplies the probe scheduler; `macros`,
`io-util`, `process` and `time` support the package integration tests. It exercises
`instantiate_async`, `func_wrap_concurrent`, `run_concurrent`, a yielding import
that returns 42, epoch cancellation of a guest loop, task abort while an import
is pending, import-future destruction and a trap in a fresh store. The S1
synchronous answer/trap probe and native denial controls remain separate checks.
Keep the settings aligned with `ComponentProvider::v2_config` and `v2_engine`.
This small fixture measures engine feasibility; it supplies neither the complete
Bus protocol journey nor resource ceilings for adversarial workloads.

The raw-pipe test prints one `N04` measurement row per target. `peak_rss_bytes`
is the process lifetime RSS high-water mark from the observer's `wait4` result
(bytes on macOS, converted from KiB on Linux). `sampled_peak_threads` is an
observed maximum at a requested 1 ms interval, rather than an exact OS thread
high-water mark. `compile_us` measures `Component::from_binary` on the compiler
thread, with WAT parsing and engine initialization outside that interval. Report
this fixture size and sampling method with the numbers. The CTO owns budget
selection and load measurements for the later resource-policy slices.

The macOS wedge test kills the fixture Home with SIGKILL in three phases:
continuous real compilation, idle input wait and a pending import. An observer
keeps the input pipe writer open, which wedges control-reader EOF independently
of the engine thread. The phase handshake precedes the kill. The compile phase
repeatedly calls the real compiler, rather than simulating work with a sleep.
All three rows require PID absence within 2 seconds of the kill, including OS
reaping. This is a parent-loss test bound, separate from the availability budget.
Cleanup kills a leftover only after recording failure. A cleanup kill cannot
pass a row. The S1 Mac path has no independent parent-loss supervisor; a failing
row holds the feasibility gate for the CTO's supervisor decision. Keep the test
and its bound when evaluating a supervisor.

## Commands for the CTO

Run in a native checkout with the repository's Rust toolchain, C compiler and
release target toolchains already available. The target list is:

| Native machine | Set before the common command block |
| --- | --- |
| macOS ARM64 | `export N04_TARGETS=aarch64-apple-darwin` |
| Linux x86-64 | `export N04_TARGETS='x86_64-unknown-linux-gnu x86_64-unknown-linux-musl'` |
| Linux ARM64 | `export N04_TARGETS='aarch64-unknown-linux-gnu aarch64-unknown-linux-musl'` |

Both Linux libc formats need native execution. Intel Macs carry no support
claim. Windows retains the existing refusal path. Cross compilation alone
supplies build evidence only. The denial plant uses the native `cc` toolchain;
record that compiler/libc beside each result, as well as the probe target libc.

From the repository root, after checking that the expected build size plus
2 GiB fits on the volume, run this same block on each machine. It owns the
shared heavy-build lease for the full command group. A busy lease stops it.
Supply an isolated build directory through the environment if local policy
requires one. Record its retention decision with the local lifecycle inventory.

```bash
python3 - <<'PY'
import fcntl, hashlib, os, pathlib, platform, subprocess

def run(args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)

repo = pathlib.Path.cwd()
common = pathlib.Path(subprocess.check_output(
    ['git', 'rev-parse', '--path-format=absolute', '--git-common-dir'], text=True).strip())
lease = common / 'local-ai-heavy-build.lock'
with lease.open('a') as lock:
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    run(['git', 'status', '--short', '--branch'])
    run(['git', 'rev-parse', 'HEAD', 'HEAD^{tree}'])
    run(['cc', '--version'])
    run(['rustc', '-Vv'])
    env = os.environ.copy()
    env['CARGO_TARGET_DIR'] = env.get('CARGO_TARGET_DIR', str(repo / 'elastos/target'))
    target_dir = (repo / 'elastos' / env['CARGO_TARGET_DIR']).resolve()
    env['CARGO_BUILD_BUILD_DIR'] = env.get('CARGO_BUILD_BUILD_DIR', str(repo / 'target-build'))
    arch = {'arm64': 'aarch64', 'aarch64': 'aarch64', 'x86_64': 'x86_64'}[platform.machine()]
    prefix = 'provider::os_entry::worker_tests::'
    for target in env['N04_TARGETS'].split():
        assert target.startswith(arch + '-'), 'use native hardware for each target'
        assert ('apple' in target) == (platform.system() == 'Darwin')
        print('N04 target=' + target, flush=True)
        run(['cargo', 'build', '--locked', '--offline', '--target', target,
             '-p', 'elastos-component-worker', '--examples'], cwd=repo / 'elastos', env=env)
        binary = target_dir / target / 'debug/examples/async_engine_probe'
        env['ELASTOS_TEST_ASYNC_PROBE'] = str(binary)
        print('probe_sha256=' + hashlib.sha256(binary.read_bytes()).hexdigest(), flush=True)
        tests = [prefix + 'async_fence::p213_async_runner_under_worker_fence',
                 prefix + 'provider_worker_plant_cannot_read_home_key_foreign_app_or_inherited_fd']
        if platform.system() == 'Darwin':
            tests += [prefix + 'async_fence::p213_macos_parent_loss_wedge']
        else:
            tests += [prefix + 'worker_dies_when_launch_parent_exits_linux_only']
        for test in tests:
            command = ['cargo', 'test', '--locked', '--offline', '--target', target,
                       '-p', 'elastos-runtime', '--features', 'worker-fence-probe', '--lib', test, '--']
            listed = subprocess.check_output(command + ['--exact', '--list'],
                                             cwd=repo / 'elastos', env=env, text=True)
            assert test + ': test' in listed, 'required native row is absent: ' + test
            run(command + ['--exact', '--nocapture', '--test-threads=1'], cwd=repo / 'elastos', env=env)
        env['ELASTOS_TEST_WASMTIME_PROBE'] = str(binary.with_name('wasmtime_probe'))
        run(['cargo', 'test', '--locked', '--offline', '--target', target,
             '-p', 'elastos-component-worker', '--test', 'wasmtime_fence', '--',
             '--nocapture', '--test-threads=1'], cwd=repo / 'elastos', env=env)
PY
```

A failed phase or denied syscall is evidence for the next decision. Keep the
native error and measurement with the candidate's owning issue. Measure each
proposed policy change on the failing target, add a test that fails when that
specific change is removed, and keep storage, network and process authority
owned by Home. This fixture introduces no policy change. The CTO rulings keep
all three target families and both shipped Linux libc formats in the gate.
