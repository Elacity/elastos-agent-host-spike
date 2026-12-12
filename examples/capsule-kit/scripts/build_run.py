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
import threading

MAX_STDERR = 4096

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
    try: work = build_input.resolve(work_path.absolute())
    except (OSError, RuntimeError) as error: raise Refusal('invalid_input') from error
    build_input.fields(spec, ('revision', 'rustc_verbose', 'target', 'source_closure', 'dependencies'))
    compiler = build_input.parse_compiler(spec['rustc_verbose'])
    env = build_input.toolchain_env()  # Before HOME moves into work_dir; nothing is created on refusal.
    prefix = isolation_prefix()
    env.update(HOME=str(work / 'home'), TMPDIR=str(work / 'tmp'), CARGO_HOME=str(work / 'cargo-home'),
               CARGO_TARGET_DIR=str(work / 'target'), RUSTUP_TOOLCHAIN=compiler['release'] + '-' + compiler['host'],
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
    tail = bytearray()
    def drain(stream):
        try:
            while chunk := stream.read(4096):
                tail.extend(chunk)
                del tail[:-MAX_STDERR]
        except (OSError, ValueError):
            pass
    def build_failure():
        encoded = bytes(tail).decode('utf-8', 'replace').strip().encode('utf-8')[-MAX_STDERR:]
        while encoded and 0x80 <= encoded[0] <= 0xBF: encoded = encoded[1:]
        detail = encoded.decode('utf-8')
        return Refusal('build_failed: ' + detail if detail else 'build_failed')
    try:
        # A session lets timeout cleanup terminate Cargo's owned descendants too.
        with subprocess.Popen(wrap(prefix, command), cwd=src, env=env, stdin=subprocess.DEVNULL,
                              stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, start_new_session=True) as process:
            reader = threading.Thread(target=drain, args=(process.stderr,), daemon=True)
            reader.start()
            try:
                process.wait(timeout=600)
            except BaseException:
                try: os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError: pass
                process.wait()
                raise
            finally:
                reader.join(timeout=2)
            if process.returncode: raise build_failure()
    except (OSError, subprocess.TimeoutExpired) as error:
        raise build_failure() from error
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
        except (ValueError, UnicodeDecodeError, RecursionError) as error: raise Refusal('invalid_spec') from error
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
