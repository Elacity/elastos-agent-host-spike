#!/usr/bin/env bash
# Use an isolated signed-release Home with an enrolled owner passkey and preinstalled Rust + wasm32-unknown-unknown.
# Usage: KT3_ISOLATED_HOME=1 ./scripts/kt3-installed-journey.sh /stable/bin/elastos warm|cold
# ELASTOS_SOURCE selects the matching checkout; Windows is unproven.
set -euo pipefail
# Python owns signal handling and child reaping for the lifetime of the journey.
exec python3 - "$@" <<'PY'
import errno, fcntl, getpass, hashlib, json, os, platform, secrets, shutil, signal, subprocess, sys, tempfile, time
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
def process_table():
    def birth(pid, printed):
        # On Linux the start that ps prints moves each time the clock is put right.
        # The kernel counts it from the start of the computer.
        try:
            return Path(f'/proc/{pid}/stat').read_text().rpartition(')')[2].split()[19]
        except OSError:
            return printed
    # ps is a leaf command. Popen's context handles its direct child on failure;
    # do not signal a numeric process group after communicate() has reaped it.
    out = subprocess.check_output(
        ['ps', '-axwwo', 'pid=,ppid=,pgid=,uid=,stat=,lstart='],
        text=True, env=dict(env, LC_ALL='C'))
    return {int(p[0]): (int(p[1]), int(p[2]), int(p[3]), p[4], birth(p[0], ' '.join(p[5:])))
            for row in out.splitlines() if len(p := row.split()) == 10}

class ProcessTree:
    """Track the child we spawn and every same-user process in its session.

    Keep the direct child unreaped until cleanup so its PID and initial group
    remain pinned. Session membership establishes ownership, including children
    reparented before observation. Recorded start times detect PID reuse; argv
    and Home coordinates carry no ownership authority.
    """
    def __init__(self, args, **kw):
        self.closed = False
        self.pids = set()
        self.groups = set()
        self.start_times = {}
        self.cleanup_notes = []
        # Deliver pending signals only after the child has an ownership record.
        blocked = signal.pthread_sigmask(signal.SIG_BLOCK, STOP_SIGNALS)
        try:
            self.child = subprocess.Popen(
                args, start_new_session=True,
                preexec_fn=lambda: signal.pthread_sigmask(signal.SIG_SETMASK, blocked), **kw)
            # start_new_session creates this session and group before Popen
            # returns. Keep the session ID even after the leader becomes a
            # zombie: Darwin may then reject getsid() on the leader itself.
            self.session_id = self.child.pid
            self.pids.add(self.child.pid)
            self.groups.add(self.child.pid)
            trees.append(self)
            try:
                session = os.getsid(self.child.pid)
            except ProcessLookupError:
                session = None
            if session != self.session_id:
                self.observe(require_zombie=True)
        finally:
            signal.pthread_sigmask(signal.SIG_SETMASK, blocked)

    def observe(self, *, require_zombie=False):
        assert not self.closed, 'Direct child has already been reaped'
        rows = process_table()
        leader = rows.get(self.child.pid)
        assert leader is not None and leader[2] == os.geteuid(), 'Lost direct child ownership'
        assert leader[1] == self.child.pid, 'Spawn did not create the expected process group'
        # Reject a live session mismatch before recording any members.
        if require_zombie and 'Z' not in leader[3]:
            raise AssertionError('Spawn did not create the expected session')
        members = {}
        for pid, row in rows.items():
            if row[2] != os.geteuid():
                continue
            try:
                # The unreaped direct child's identity is pinned by Popen;
                # its checked row remains authoritative after it exits.
                if pid != self.child.pid and os.getsid(pid) != self.session_id:
                    continue
            except ProcessLookupError:
                continue
            if pid in self.start_times and self.start_times[pid] != row[4]:
                self.pids.discard(pid)
                # A changed identity still in this session prevents a success
                # receipt, but supplies no authority to signal its new group.
                raise RuntimeError(f'Process start time changed in owned session: {pid}')
            self.start_times[pid] = row[4]
            members[pid] = row
        assert self.child.pid in members, 'Lost direct child session ownership'
        assert os.getpid() not in members, 'Cleanup overlaps the journey runner'
        self.pids = set(members)
        self.groups = {row[1] for row in members.values()}
        assert os.getpgrp() not in self.groups, 'Cleanup overlaps the journey process group'
        return members

    def running(self):
        return 'Z' not in self.observe()[self.child.pid][3]

    def stop(self):
        blocked = signal.pthread_sigmask(signal.SIG_BLOCK, STOP_SIGNALS)
        try:
            self._stop()
        finally:
            signal.pthread_sigmask(signal.SIG_SETMASK, blocked)

    def _stop(self):
        if self.closed:
            return
        for sig in (signal.SIGTERM, signal.SIGKILL):
            deadline = time.monotonic() + 5
            while True:
                members = self.observe()
                alive = {pid: row for pid, row in members.items() if 'Z' not in row[3]}
                zombies = {pid for pid, row in members.items()
                           if pid != self.child.pid and 'Z' in row[3]}
                for pid in zombies:
                    # Reap direct/adopted children when the kernel permits it.
                    # Reparented descendants belong to the system reaper; keep
                    # the direct child pinned until those rows disappear as well.
                    with suppress(ChildProcessError):
                        os.waitpid(pid, os.WNOHANG)
                if not alive and not zombies:
                    self.child.wait(timeout=1)
                    self.closed = True
                    return
                groups = {row[1] for row in alive.values()}
                assert os.getpgrp() not in groups, 'Cleanup overlaps the journey process group'
                for group in sorted(groups):
                    try:
                        os.killpg(group, sig)
                    except ProcessLookupError:
                        pass
                    except PermissionError as error:
                        if error.errno != errno.EPERM:
                            raise
                        # Darwin can report EPERM when an owned group exits.
                        # Continue other groups, then check the process table;
                        # a surviving process still fails cleanup honestly.
                        note = f'Owned group {group}: signal {sig} returned EPERM (possibly exited)'
                        if note not in self.cleanup_notes:
                            self.cleanup_notes.append(note)
                            print(note, file=sys.stderr, flush=True)
                if time.monotonic() >= deadline:
                    break
                time.sleep(.05)
        raise RuntimeError('Cleanup timed out; surviving PIDs: ' + ', '.join(map(str, sorted(alive)))
                           + '; unreaped descendant PIDs: ' + ', '.join(map(str, sorted(zombies))))

STOP_SIGNALS = (signal.SIGHUP, signal.SIGINT, signal.SIGTERM)
trees = []
def handle_signal(signum, _frame):
    for sig in STOP_SIGNALS:
        signal.signal(sig, signal.SIG_IGN)
    sys.exit(128 + signum)
for sig in STOP_SIGNALS:
    signal.signal(sig, handle_signal)
def run(*args, **kw):
    kw.setdefault('env', env)
    # A file avoids waiting on a pipe held by an orphan after command self-exit.
    with tempfile.TemporaryFile(mode='w+') as output:
        first = len(trees)
        try:
            tree = ProcessTree([str(a) for a in args], stdout=output, **kw)
            while tree.running():
                time.sleep(.05)
        finally:
            for started in reversed(trees[first:]):
                started.stop()
        if tree.child.returncode:
            raise subprocess.CalledProcessError(tree.child.returncode, args)
        output.seek(0)
        return output.read()
me = os.geteuid()
self_proc = process_table().get(os.getpid())
assert self_proc is not None and self_proc[2] == me, 'Process table check failed before starting Home'
snapshot = json.loads(run(binary, 'home', '--status', '--json'))
data = Path(snapshot['data_dir']).resolve()
assert data.is_dir() and (data / 'components.json').is_file(), 'Install the signed release first'
assert not snapshot['runtime']['running'], 'Stop the isolated Home before this test'
coords_path = data / 'home-runtime-coords.json'
assert not os.path.lexists(coords_path), 'Remove stale home-runtime-coords.json before this test'
assert shutil.disk_usage(data).free >= 6 * 1024**3, 'Build estimate 4 GiB plus 2 GiB reserve required'
assert 'wasm32-unknown-unknown' in run('rustup', 'target', 'list', '--installed')
def prepare_work(work):
    # The CLI creates its private Cargo target under TMPDIR. Cargo cannot
    # put a path containing ':' on the dynamic library search path.
    scratch = work
    if os.pathsep in str(work):
        scratch = Path('/tmp')
        if shutil.disk_usage(scratch).free < 6 * 1024**3:
            raise RuntimeError('Cargo temporary volume needs 4 GiB plus 2 GiB reserve')
    work.mkdir(mode=0o700)
    return str(scratch)
work = data / ('kt3-journey-' + secrets.token_hex(6))
build_tmpdir = prepare_work(work)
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
HOME_URL = 'http://localhost:' + str(int(os.environ.get('KT3_PORT', '61883')))
def http(path, body=None, expected=200):
    headers = {'Origin': HOME_URL, 'Referer': HOME_URL + '/home/', 'Sec-Fetch-Site': 'same-origin',
               'Content-Type': 'application/json', 'x-elastos-home-token': token}
    remember_home_processes()
    req = Request(HOME_URL+path, data=None if body is None else json.dumps(body).encode(), headers=headers)
    try:
        answer = opener.open(req, timeout=75)
    except HTTPError as error:
        answer = error
    with answer:
        status, content = answer.code, answer.read().decode()
    remember_home_processes()
    receipt['steps'].append(dict(http=path, expected=expected, status=status))
    print(f'{req.get_method()} {path}: HTTP {status}; expected {expected}', flush=True)
    assert status == expected, f'Unexpected HTTP status for {path}'
    return content
def start_home():
    global gateway
    with (work / 'home.log').open('w') as log:
        gateway = ProcessTree([str(binary), 'gateway', '--addr', HOME_URL.removeprefix('http://')],
                              env=env, stdout=log, stderr=log)
    remember_home_processes()
    for _ in range(600):
        assert gateway.running(), 'Home exited; inspect the private home.log'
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
    print(f"In {HOME_URL}/home/, sign in as owner and approve publisher {signed['signer_did']} "
          f"with fingerprint {signed['fingerprint']} using your passkey.", flush=True)
    claim = dict(request_id=request['request_id'], requester_secret=secret)
    for _ in range(140):
        result = json.loads(http('/api/home/publisher-trust/claim', claim))
        if result['approved']:
            return
        if result['state'] != 'waiting':
            raise RuntimeError('Publisher approval ended: ' + result['state'])
        time.sleep(2)
    raise RuntimeError('Publisher approval timed out')
def build():
    common = run('git', '-C', source, 'rev-parse', '--path-format=absolute', '--git-common-dir').strip()
    with (Path(common) / 'local-ai-heavy-build.lock').open('a') as lease:
        fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return run(binary, 'capsule', 'build', cwd=capsule, env=dict(env, TMPDIR=build_tmpdir))
def frame():
    starter = [
        dict(kind='heading', level=1, spans=[dict(style='plain', text='Starter')]),
        dict(kind='paragraph', spans=[dict(style='plain', text='Presses: 0. Note: '),
                                      dict(style='plain', text='')]),
    ]
    for _ in range(100):
        content = http('/api/apps/home/frame?app=' + launched['id'])
        if json.loads(content)['nodes'][:2] == starter:
            print(content, flush=True)
            return
        time.sleep(.1)
    raise RuntimeError('Expected Bus v2 frame missing')
def remember_home_processes():
    if gateway is None or gateway.closed:
        return set(), set()
    members = gateway.observe()
    alive = {pid: row for pid, row in members.items() if 'Z' not in row[3]}
    return set(alive), {row[1] for row in alive.values()}
def stop_home():
    failures = []
    # Also stop a command interrupted during init, build, signing or staging.
    for tree in reversed(trees):
        try:
            tree.stop()
        except BaseException as error:
            failures.append(str(error))
    receipt['cleanup_notes'] = [note for tree in trees for note in tree.cleanup_notes]
    if failures:
        receipt['cleanup'] = '; '.join(failures)
        raise RuntimeError(receipt['cleanup'])
    receipt['cleanup'] = 'All tracked process trees exited; direct children reaped'
cleaned_up = False
def cleanup_and_receipt():
    global cleaned_up
    for sig in STOP_SIGNALS:
        signal.signal(sig, signal.SIG_IGN)
    if cleaned_up:
        return
    cleaned_up = True
    try:
        step('stop_home_and_children', stop_home)
    except BaseException:
        receipt['result'] = 'cleanup_failed'
        raise
    finally:
        receipt['seconds'] = time.time()-receipt['started_at']
        (work / 'receipt.json').write_text(json.dumps(receipt, indent=2)+'\n')
        print(f"Private receipt: {work / 'receipt.json'}; retain for review, then remove this test run.", flush=True)
try:
    try:
        step('start_home', start_home)
        step('init', lambda: run(binary, 'init', 'kt3-resident', '--type', 'bus2', cwd=work))
        capsule = work / 'kt3-resident'
        step('build', build)
        bundle = capsule / 'dist' / 'bundle'
        signed = json.loads(step('sign', lambda: run(binary, 'sign-bundle', bundle, '--out', work / 'bundle.sig.json')))
        step('publisher_approval', approve)
        staged = json.loads(step('stage', lambda: run(binary, 'stage-bundle', bundle, '--signature', work / 'bundle.sig.json')))
        assert staged['cid'] == signed['cid']
        print(f'Supply the Home-page token bound to your human admin passkey from your signed-in session at {HOME_URL}/home/.', flush=True)
        token = step('owner_token', lambda: getpass.getpass('Owner Home token: '))
        body = dict(cid=staged['cid'])
        launched = json.loads(step('launch', lambda: http('/api/apps/home/launch/resident', body)))
        coords = json.loads(coords_path.read_text())
        assert coords['pid'] != gateway.child.pid and coords['pid'] > 0
        receipt.update(gateway_pid=gateway.child.pid, runtime_pid=coords['pid'])
        step('http_frame_only', frame)
        receipt['cid'], receipt['app_id'] = staged['cid'], launched['id']
        step('revoke', lambda: http('/api/home/publisher-trust/revoke', dict(did=signed['signer_did'])))
        refusal = step('next_launch_refused', lambda: http('/api/apps/home/launch/resident', body, expected=400))
        assert any(code in refusal for code in ('bundle_trust_set_empty', 'bundle_signature_not_accepted'))
        step('frame_after_revoke', frame)
        print('HTTP frame read passed. Revocation applies to future launches; the resident continues.', flush=True)
        receipt['result'] = 'passed'
    finally:
        cleanup_and_receipt()
finally:
    cleanup_and_receipt()
PY
