"""Compare complete release closures and CIDs, then verify both detached claims."""
import importlib.util, itertools, json, os, re, signal, stat, subprocess, sys
from pathlib import Path

loader = importlib.util.spec_from_file_location('release', Path(__file__).with_name('release.py'))
release = importlib.util.module_from_spec(loader)
loader.loader.exec_module(release)
BUNDLE_MANIFEST = release.BUNDLE_MANIFEST


class Refusal(ValueError):
    def __init__(self, code, detail=''):
        super().__init__(code)
        self.code, self.detail = code, detail


def has_symlink(path):
    return any(stat.S_ISLNK(os.lstat(p).st_mode) for p in reversed((path, *path.parents)))


def release_paths(raw):
    text = os.fspath(raw)
    if not text or '..' in text.split('/'): raise Refusal('missing_release', text or '<empty>')
    root = Path(raw).absolute()
    paths = (root, root / 'bundle', root / 'claim.json')
    try:
        for path, check in zip(paths, (stat.S_ISDIR, stat.S_ISDIR, stat.S_ISREG)):
            if has_symlink(path): raise Refusal('symlink_in_path')
            if not check(os.lstat(path).st_mode): raise Refusal('missing_release', str(path))
    except OSError: raise Refusal('missing_release', str(path)) from None
    return paths[1:]


def listing_lines(doc):
    return [json.dumps(e, sort_keys=True, separators=(',', ':')) for e in doc['files']]


def run(a, b, *, bundle_cmd=None):
    paths = [release_paths(raw) for raw in (a, b)]
    command = bundle_cmd if bundle_cmd is not None else [
        'cargo', 'run', '--locked', '--offline', '--quiet', '--manifest-path',
        str(BUNDLE_MANIFEST), '-p', 'capsule-bundle', '--']
    def invoke(args):
        try:
            with subprocess.Popen(command + list(map(str, args)), cwd=BUNDLE_MANIFEST.parent,
                                  stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                  text=True, encoding='utf-8', start_new_session=True) as proc:
                try: stdout, stderr = proc.communicate(timeout=120)
                except BaseException:
                    try: os.killpg(proc.pid, signal.SIGKILL)
                    except ProcessLookupError: pass
                    proc.wait()
                    raise
                if proc.returncode:
                    match = re.search(r'^refused: ([a-z_]+):', stderr, re.MULTILINE)
                    raise Refusal(match.group(1) if match else 'bundle_failed')
                return stdout.strip()
        except subprocess.TimeoutExpired: raise Refusal('timeout') from None
        except OSError: raise Refusal('io_error') from None
        except UnicodeError: raise Refusal('invalid_listing') from None
    listings = []
    for bundle, _ in paths:
        raw = invoke(['listing', bundle])
        try: doc = json.loads(raw)
        except ValueError: raise Refusal('invalid_listing') from None
        if not (isinstance(doc, dict) and set(doc) == {'schema', 'files'} and
                doc['schema'] == 'elastos.capsule.closure/v1' and isinstance(doc['files'], list) and
                all(isinstance(e, dict) and set(e) == {'path', 'size', 'sha256'} and
                    isinstance(e['path'], str) and type(e['size']) is int and e['size'] >= 0 and
                    isinstance(e['sha256'], str) for e in doc['files'])):
            raise Refusal('invalid_listing')
        listings.append(listing_lines(doc))
    for la, lb in itertools.zip_longest(*listings, fillvalue='<missing>'):
        if la != lb: raise Refusal('listing_mismatch', f'a: {la}\nb: {lb}')
    cids = [invoke(['cid', bundle]) for bundle, _ in paths]
    if not cids[0] or cids[0] != cids[1]: raise Refusal('cid_mismatch', f'a: {cids[0]}\nb: {cids[1]}')
    for bundle, claim in paths:
        if invoke(['verify', bundle, claim]) != cids[0]: raise Refusal('cid_mismatch')
    return cids[0]


def main(args):
    if len(args) != 2:
        print('usage: parity.py <a-release-dir> <b-release-dir>', file=sys.stderr)
        return 2
    try:
        print(run(*args))
        return 0
    except Refusal as error:
        if '\n' in error.detail: print(error.detail, file=sys.stderr)
        print('refused: ' + error.code + (': ' + error.detail if error.detail and '\n' not in error.detail else ''), file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
