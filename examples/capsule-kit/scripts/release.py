"""Build, pack and sign one pinned capsule; publish only a verified result."""
import argparse, hashlib, importlib.util, json, os, re, shutil, signal, stat, subprocess, sys
import tempfile, unicodedata
from pathlib import Path

# The guest gate calls ../scripts/release_test.py. Resolve that path before
# counting ancestors to find the sibling viewer's bundle workspace.
MODULE = Path(__file__).resolve()
loader = importlib.util.spec_from_file_location('build_run', MODULE.with_name('build_run.py'))
build_run = importlib.util.module_from_spec(loader)
loader.loader.exec_module(build_run)
Refusal = build_run.Refusal
BUNDLE_MANIFEST = MODULE.parents[2] / 'photo-viewer/bundle/Cargo.toml'


def require(ok, reason):
    if not ok: raise Refusal(reason)


def has_symlink(path): return any(p.is_symlink() for p in (path, *path.parents))


def read(path, limit):
    # Check prefixes too: copying into staging must preserve symlink refusals.
    require(not has_symlink(path), 'symlink_input')
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), 'rb') as file:
        require(stat.S_ISREG(os.fstat(file.fileno()).st_mode), 'regular_file_required')
        data = file.read(limit + 1)
    require(len(data) <= limit, 'size_limit')
    return data


def run(spec_path, repo, work_dir, target, capsule_dir, *, key, out, bundle_cmd=None):
    stage, tmp = 'output', None
    try:
        raw_out = os.fspath(out)
        require(raw_out not in ('', '.', '/') and '..' not in raw_out.split('/') and
                raw_out.split('/')[-1] not in ('', '.'), 'invalid_output')
        out = Path(out).absolute()
        require(out.parent.is_dir() and not has_symlink(out.parent), 'invalid_output')
        require(not os.path.lexists(out), 'out_exists')
        spec_path, repo, work_dir, capsule_dir, key = [Path(p).absolute() for p in
                                                     (spec_path, repo, work_dir, capsule_dir, key)]
        stage = 'build'
        spec = json.loads(read(spec_path, build_run.build_input.MAX_BYTES))
        stage = 'layout'
        manifest = read(capsule_dir / 'capsule.json', build_run.build_input.MAX_BYTES)
        doc = json.loads(manifest)
        require(isinstance(doc, dict) and doc.get('role') != 'content' and
                doc.get('execution') != 'web-projection', 'component_required')
        entry = doc.get('entrypoint')
        require(isinstance(entry, str) and entry.endswith('.wasm') and
                all(p.casefold() not in ('', '.', '..', 'capsule.json') for p in entry.split('/')) and
                not any(unicodedata.category(c) == 'Cc' or c == '\\' for c in entry), 'invalid_entrypoint')
        stage = 'output'
        tmp = Path(tempfile.mkdtemp(prefix='.release-', dir=out.parent))
        source, result = tmp / 'source', tmp / 'result'
        source.mkdir(); result.mkdir()
        stage = 'build'
        artifact, digest = build_run.run(spec, repo, work_dir, target)
        stage = 'layout'
        wasm = read(Path(artifact).absolute(), build_run.build_input.MAX_BYTES)
        require(hashlib.sha256(wasm).hexdigest() == digest, 'digest_mismatch')
        (source / 'capsule.json').write_bytes(manifest)
        dest = source / entry
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(wasm)
        command = bundle_cmd if bundle_cmd is not None else [
            'cargo', 'run', '--locked', '--offline', '--quiet', '--manifest-path',
            str(BUNDLE_MANIFEST), '-p', 'capsule-bundle', '--']
        def invoke(args):
            with subprocess.Popen(command + args, cwd=BUNDLE_MANIFEST.parent, stdin=subprocess.DEVNULL,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True) as proc:
                try: stdout, stderr = proc.communicate(timeout=120)
                except BaseException:
                    try: os.killpg(proc.pid, signal.SIGKILL)
                    except ProcessLookupError: pass
                    proc.wait()
                    raise
                if proc.returncode != 0:
                    match = re.search(r'^refused: ([a-z_]+):', stderr, re.MULTILINE)
                    raise Refusal(match.group(1) if match else stage + '_failed')
                return stdout.strip()
        bundle, claim = result / 'bundle', result / 'claim.json'
        stage = 'pack'
        cid = invoke(['pack', str(source), str(bundle)])
        require(bool(cid), 'empty_cid')
        stage = 'sign'
        invoke(['sign', str(bundle), '--key', str(key), '--out', str(claim)])
        require(claim.is_file(), 'missing_claim')
        stage = 'verify'
        require(invoke(['verify', str(bundle), str(claim)]) == cid, 'cid_mismatch')
        stage = 'rename'
        require(not os.path.lexists(out), 'out_exists')
        os.rename(result, out)
        return out / 'bundle', cid, out / 'claim.json'
    except (Refusal, OSError, ValueError, RecursionError, subprocess.SubprocessError) as error:
        code = (str(error) if isinstance(error, Refusal) else 'timeout' if isinstance(error, subprocess.TimeoutExpired)
                else 'io_error' if isinstance(error, OSError) else 'invalid_input')
        raise Refusal(stage + '_failed: ' + code) from None
    finally:
        if tmp is not None and tmp.exists(): shutil.rmtree(tmp)


def main(args):
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('spec_path', 'repo', 'work_dir', 'target', 'capsule_dir'): parser.add_argument(name)
    parser.add_argument('--key', required=True)
    parser.add_argument('--out', required=True)
    options = parser.parse_args(args)
    try:
        print(*run(**vars(options)), sep='\n')
        return 0
    except Refusal as error:
        print('refused: ' + str(error), file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
