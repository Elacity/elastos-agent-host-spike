"""Build a pinned path-only crate with OS network isolation (Python 3.11+)."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import signal
import stat
import subprocess
import sys

MODULE = Path(__file__).resolve()
loader = importlib.util.spec_from_file_location('build_input', MODULE.with_name('build_input.py'))
build_input = importlib.util.module_from_spec(loader)
loader.loader.exec_module(build_input)
Refusal = build_input.Refusal


def wrap(prefix, command):
    return prefix + command


def isolation_prefix():
    if sys.platform == 'darwin':
        candidates = [['/usr/bin/sandbox-exec', '-p', '(version 1)\n(allow default)\n(deny network*)\n']]
    elif sys.platform == 'linux':
        tool = next((p for p in ('/usr/bin/unshare', '/bin/unshare') if os.access(p, os.X_OK)), None)
        candidates = [[tool, '--net', '--map-root-user', '--']] if tool else []
        if tool and os.geteuid() == 0: candidates.append([tool, '--net', '--'])
    else:
        candidates = []
    for prefix in candidates:
        try:
            result = subprocess.run(prefix + [sys.executable, '-I', '-c', ''],
                                    cwd='/', capture_output=True, timeout=15)
            if result.returncode == 0: return prefix
        except (OSError, subprocess.TimeoutExpired):
            pass
    raise Refusal('network_isolation_unavailable')


def run(spec, repo, work_dir, target):
    """Return (Wasm Path, SHA-256 hex). Caller removes work_dir after use."""
    if not isinstance(target, str): raise TypeError('target must be a string')
    repo, work_path = Path(repo), Path(work_dir)
    try: work = work_path.absolute().resolve()
    except OSError as error: raise Refusal('invalid_input') from error
    prefix = isolation_prefix()
    verbose = spec.get('rustc_verbose') if isinstance(spec, dict) else None
    pairs = dict(line.split(': ', 1) for line in verbose.splitlines()[1:] if ': ' in line) if isinstance(verbose, str) else {}
    if not (build_input.matches(r'\d+\.\d+\.\d+', pairs.get('release')) and
            build_input.matches(build_input.TRIPLE, pairs.get('host'))):
        return build_input.prepare(spec, repo, work_dir, '', target)
    env = {k: os.environ[k] for k in ('PATH', 'RUSTUP_HOME') if k in os.environ}
    env.update(HOME=str(work / 'home'), TMPDIR=str(work / 'tmp'), CARGO_HOME=str(work / 'cargo-home'),
               CARGO_TARGET_DIR=str(work / 'target'), RUSTUP_TOOLCHAIN=pairs['release'] + '-' + pairs['host'],
               CARGO_INCREMENTAL='0', SOURCE_DATE_EPOCH='0', LC_ALL='C', TZ='UTC')
    def observe(args):
        try:
            result = subprocess.run(wrap(prefix, args), cwd='/', env=env, capture_output=True, timeout=30)
            if result.returncode: raise Refusal('unpinned_compiler')
            return result.stdout.decode('utf-8')
        except (OSError, UnicodeDecodeError, subprocess.TimeoutExpired) as error:
            raise Refusal('unpinned_compiler') from error
    observed = observe(['rustc', '-vV'])
    sysroot = build_input.check_sysroot(observe(['rustc', '--print', 'sysroot']).rstrip('\r\n'))
    src, env, command = build_input.prepare(spec, repo, work_dir, observed, target, sysroot=sysroot)
    try:
        # A session lets timeout cleanup terminate Cargo's owned descendants too.
        with subprocess.Popen(wrap(prefix, command), cwd=src, env=env, stdin=subprocess.DEVNULL,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True) as process:
            try:
                process.wait(timeout=600)
            except BaseException:
                try: os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError: pass
                process.wait()
                raise
            if process.returncode: raise Refusal('build_failed')
    except (OSError, subprocess.TimeoutExpired) as error:
        raise Refusal('build_failed') from error
    directory = Path(env['CARGO_TARGET_DIR']) / target / ('release' if '--release' in command else 'debug')
    try:
        artifacts = [p for p in directory.iterdir() if p.name.endswith('.wasm')] if directory.exists() else []
        if any(p.is_symlink() or not p.is_file() for p in artifacts): raise Refusal('invalid_artifact')
        if not artifacts: raise Refusal('missing_artifact')
        if len(artifacts) != 1: raise Refusal('multiple_artifacts')
        artifact = artifacts[0]
        with os.fdopen(os.open(artifact, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), 'rb') as output:
            if not stat.S_ISREG(os.fstat(output.fileno()).st_mode): raise Refusal('invalid_artifact')
            digest = hashlib.file_digest(output, 'sha256').hexdigest()
        return artifact, digest
    except OSError as error:
        raise Refusal('invalid_artifact') from error


def main(args):
    if len(args) != 4:
        print('usage: build_run.py <spec.json> <repo> <work_dir> <target>', file=sys.stderr)
        return 2
    try:
        with open(args[0], 'rb') as source: data = source.read(build_input.MAX_BYTES + 1)
        if len(data) > build_input.MAX_BYTES: raise Refusal('invalid_spec')
        try: spec = json.loads(data)
        except (ValueError, UnicodeDecodeError) as error: raise Refusal('invalid_spec') from error
        artifact, digest = run(spec, *args[1:])
        print(f'{digest}  {artifact}')
        return 0
    except Refusal as error:
        print('refused: ' + str(error), file=sys.stderr)
        return 1
    except OSError:
        print('refused: invalid_input', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
