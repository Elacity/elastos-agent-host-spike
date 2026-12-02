#!/usr/bin/env bash
# Use an isolated signed-release Home with an enrolled owner passkey and preinstalled Rust + wasm32-unknown-unknown.
# Usage: KT3_ISOLATED_HOME=1 ./scripts/kt3-installed-journey.sh /stable/bin/elastos warm|cold
# ELASTOS_SOURCE selects the matching checkout; Windows is unproven.
set -euo pipefail
cleanup() { if [[ -n "${runner:-}" ]]; then kill -TERM "$runner" 2>/dev/null || true; wait "$runner" || true; fi; }
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
python3 - "$@" <<'PY' &
import fcntl, getpass, hashlib, json, os, platform, secrets, shutil, signal, subprocess, sys, time
from pathlib import Path
from contextlib import suppress
from urllib.error import HTTPError, URLError
from urllib.request import Request, build_opener, HTTPRedirectHandler, ProxyHandler
assert len(sys.argv) == 3, 'Usage: kt3-installed-journey.sh /stable/bin/elastos warm|cold'
assert platform.system() in ('Darwin', 'Linux'), 'Windows unproven'
assert os.environ.get('KT3_ISOLATED_HOME') == '1', 'Use an isolated installed test Home'
binary = Path(sys.argv[1]).resolve(strict=True)
assert not any(p in ('tmp', 'target') for p in binary.parts), 'Use a stable installation'
mode = sys.argv[2]
assert mode in ('warm', 'cold'), 'Choose warm (--offline) or cold (empty Cargo cache, network enabled)'
source = Path(os.environ['ELASTOS_SOURCE']).resolve(strict=True)
env = dict(os.environ, CARGO_NET_OFFLINE=str(mode == 'warm').lower())
def run(*args, **kw):
    with subprocess.Popen([str(a) for a in args], env=env, text=True,
                          stdout=subprocess.PIPE, start_new_session=True, **kw) as child:
        try:
            output, _ = child.communicate()
            if child.returncode:
                raise subprocess.CalledProcessError(child.returncode, args)
            return output
        finally:
            with suppress(ProcessLookupError):
                os.killpg(child.pid, signal.SIGKILL)
snapshot = json.loads(run(binary, 'home', '--status', '--json'))
data = Path(snapshot['data_dir']).resolve()
assert data.is_dir() and (data / 'components.json').is_file(), 'Install the signed release first'
run('ps', '-axo', 'pid=,ppid=')  # Prove cleanup access before starting Home.
assert not snapshot['runtime']['running'], 'Stop the isolated Home before this test'
assert shutil.disk_usage(data).free >= 6 * 1024**3, 'Build estimate 4 GiB plus 2 GiB reserve required'
assert 'wasm32-unknown-unknown' in run('rustup', 'target', 'list', '--installed')
work = data / ('kt3-journey-' + secrets.token_hex(6))
work.mkdir(mode=0o700)
env.update(CARGO_TARGET_DIR=str(work / 'build'), CARGO_BUILD_BUILD_DIR=str(work / 'build-cache'))
if mode == 'cold':
    env['CARGO_HOME'] = str(work / 'cargo-cache')
receipt = dict(machine=platform.node(), platform=platform.platform(), architecture=platform.machine(), release=run(binary, '--version').strip(),
               source_commit=run('git', '-C', source, 'rev-parse', 'HEAD').strip(),
               source_tree=run('git', '-C', source, 'rev-parse', 'HEAD^{tree}').strip(),
               source_dirty=bool(run('git', '-C', source, 'status', '--porcelain')),
               binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(), cache=mode, build_cache='fresh',
               components_sha256=hashlib.sha256((data / 'components.json').read_bytes()).hexdigest(),
               network='offline' if mode == 'warm' else 'enabled', windows='unproven',
               conditions='Signed release and Rust + wasm target preinstalled; owner approval includes human time',
               started_at=time.time(), steps=[], result='failed')
gateway, token = None, ''
def step(name, fn):
    begin = time.time()
    try:
        return fn()
    finally:
        receipt['steps'].append(dict(step=name, started_at=begin, seconds=time.time()-begin))
class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None
opener = build_opener(ProxyHandler({}), NoRedirect())
url = 'http://localhost:' + str(int(os.environ.get('KT3_PORT', '61883')))
def http(path, body=None, expected=200):
    headers = {'Origin': url, 'Content-Type': 'application/json', 'x-elastos-home-token': token}
    req = Request(url+path, data=None if body is None else json.dumps(body).encode(), headers=headers)
    try:
        answer = opener.open(req, timeout=75)
    except HTTPError as error:
        answer = error
    with answer:
        status, content = answer.code, answer.read().decode()
    receipt['steps'].append(dict(http=path, expected=expected, status=status))
    print(f'{req.get_method()} {path}: HTTP {status}; expected {expected}', flush=True)
    assert status == expected, f'Unexpected HTTP status for {path}'
    return content
def start_home():
    global gateway
    log = (work / 'home.log').open('w')
    gateway = subprocess.Popen([str(binary), 'gateway', '--addr', url.removeprefix('http://')],
                               env=env, stdout=log, stderr=log, start_new_session=True)
    log.close()
    for _ in range(600):
        assert gateway.poll() is None, 'Home exited; inspect the private home.log'
        try:
            http('/')  # Home readiness: HTTP 200.
            return
        except URLError:
            time.sleep(.1)
    raise RuntimeError('Home readiness timed out')
def approve():
    secret = secrets.token_urlsafe(32)
    request = json.loads(http('/api/home/publisher-trust/request',
                             dict(requester_secret=secret, did=signed['signer_did'], app_name='kt3-resident')))
    print(f"In {url}, sign in as owner and approve publisher {signed['signer_did']} "
          f"with fingerprint {signed['fingerprint']} using your passkey.", flush=True)
    claim = dict(request_id=request['request_id'], requester_secret=secret)
    for _ in range(140):
        if json.loads(http('/api/home/publisher-trust/claim', claim))['approved']:
            return
        time.sleep(2)
    raise RuntimeError('Publisher approval timed out')
def build():
    common = run('git', '-C', source, 'rev-parse', '--path-format=absolute', '--git-common-dir').strip()
    with (Path(common) / 'local-ai-heavy-build.lock').open('a') as lease:
        fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return run(source / 'scripts/build-component-capsule.sh', capsule)
def frame():
    for _ in range(100):
        if 'Hello from Bus v2' in http('/api/apps/home/frame?app=' + launched['id']):
            return
        time.sleep(.1)
    raise RuntimeError('Expected Bus v2 frame missing')
def stop_home():
    if gateway is None:
        return
    rows = [tuple(map(int, row.split())) for row in run('ps', '-axo', 'pid=,ppid=').splitlines()]
    owned = {os.getpid()}
    for _ in rows:
        owned.update(pid for pid, parent in rows if parent in owned)
    owned.remove(os.getpid())
    for sig in (signal.SIGTERM, signal.SIGKILL):
        for pid in sorted(owned, reverse=True):
            with suppress(ProcessLookupError):
                os.kill(pid, sig)
        time.sleep(.2)
    gateway.wait(timeout=5)
signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
signal.signal(signal.SIGINT, lambda *_: sys.exit(130))
try:
    step('start_home', start_home)
    step('init', lambda: run(binary, 'init', 'kt3-resident', '--type', 'bus2', cwd=work))
    capsule = work / 'kt3-resident'
    step('lockfile', lambda: run('cargo', 'generate-lockfile', '--manifest-path', capsule / 'Cargo.toml'))
    step('build', build)
    signed = json.loads(step('sign', lambda: run(binary, 'sign-bundle', capsule, '--out', work / 'bundle.sig.json')))
    step('publisher_approval', approve)
    staged = json.loads(step('stage', lambda: run(binary, 'stage-bundle', capsule, '--signature', work / 'bundle.sig.json')))
    assert staged['cid'] == signed['cid']
    print(f'Supply the owner Home token from your signed-in session at {url}.', flush=True)
    token = step('owner_token', lambda: getpass.getpass('Owner Home token: '))
    body = dict(cid=staged['cid'])
    launched = json.loads(step('launch', lambda: http('/api/apps/home/launch/resident', body)))
    coords = json.loads((data / 'home-runtime-coords.json').read_text())
    assert coords['pid'] != gateway.pid and coords['pid'] > 0
    receipt.update(gateway_pid=gateway.pid, runtime_pid=coords['pid'])
    step('http_frame_only', frame)
    receipt['cid'], receipt['app_id'] = staged['cid'], launched['id']
    step('revoke', lambda: http('/api/home/publisher-trust/revoke', dict(did=signed['signer_did'])))
    refusal = step('next_launch_refused', lambda: http('/api/apps/home/launch/resident', body, expected=400))
    assert any(code in refusal for code in ('bundle_trust_set_empty', 'bundle_signature_not_accepted'))
    step('frame_after_revoke', frame)
    print('HTTP frame read passed. Revocation applies to future launches; the resident continues.', flush=True)
    receipt['result'] = 'passed'
finally:
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    try:
        step('stop_home_and_children', stop_home)
    except BaseException:
        receipt['result'] = 'cleanup_failed'
        raise
    finally:
        receipt['seconds'] = time.time()-receipt['started_at']
        (work / 'receipt.json').write_text(json.dumps(receipt, indent=2)+'\n')
        print(f"Private receipt: {work / 'receipt.json'}; retain for review, then remove this test run.", flush=True)
PY
runner=$!
wait "$runner"
runner=
