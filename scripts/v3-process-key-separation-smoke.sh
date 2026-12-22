#!/bin/bash
# Start an installed managed Home and watch, from outside, the files each
# process opens. Only the Runtime process may open a key file. Home must not
# start when Runtime cannot take custody of the installed key.
set -eu
exec python3 -IB - "$0" "$@" <<'PY'
import contextlib, fcntl, json, os, re, runpy, shutil, signal, socket, subprocess, sys, tempfile, time, urllib.error, urllib.request
from pathlib import Path

if len(sys.argv) != 6:
    raise SystemExit("usage: v3-process-key-separation-smoke.sh ELASTOS BUNDLE_CID LOCALHOST_PROVIDER OBJECT_PROVIDER")
script, runtime, bundle_cid, localhost, library = sys.argv[1:]
root = Path(script).resolve().parents[1]
fixture = runpy.run_path(str(root / "scripts/holder-canary-fixture.py"))
mac = sys.platform == "darwin"
os.umask(0o077)
PORT = 8090
URL = f"http://localhost:{PORT}/home/"
# Names of every secret file an install can hold, in any folder.
KEYS = re.compile(r"(\.key|\.key\.enc|key\.hex|[-_]key|/credentials\.json)$|/identity(/|$)|/model-provider/secrets/")
# Pages that need a key once somebody has signed in, or before that.
KEY_PAGES = {
    "GET": ["/healthz", "/home/", "/api/auth/passkey/status", "/api/auth/passkeys", "/api/auth/recovery/status", "/api/auth/home/lock-status", "/api/auth/wallet-methods"],
    "POST": ["/api/auth/passkey/register/begin", "/api/auth/passkey/authenticate/begin", "/api/auth/owner-recovery/begin",
             "/api/auth/evm/challenge", "/api/auth/btc/challenge", "/api/auth/wallet/signin/begin",
             "/api/auth/sessions/refresh", "/api/auth/recovery/full-export", "/api/auth/home/unlock",
             "/api/apps/marketplace/listing"],
}

WITNESS = r"""
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/param.h>
#include <unistd.h>
static void note(int dir, const char *path) {
    static int log = -1;
    char base[MAXPATHLEN] = "", line[2 * MAXPATHLEN + 32];
    if (log < 0) {
        const char *name = getenv("KEY_WITNESS_LOG");
        if (!name || (log = open(name, O_WRONLY | O_APPEND | O_CREAT | O_CLOEXEC, 0600)) < 0) _exit(97);
    }
    if (path[0] != '/' && dir != AT_FDCWD) fcntl(dir, F_GETPATH, base);
    int n = snprintf(line, sizeof line, "%d %s/%s\n", getpid(), base, path);
    if (write(log, line, n) != n) _exit(98);
}
static int w_open(const char *path, int flags, ...) {
    va_list a; va_start(a, flags); int mode = flags & O_CREAT ? va_arg(a, int) : 0; va_end(a);
    int fd = open(path, flags, mode); note(AT_FDCWD, path); return fd;
}
static int w_openat(int dir, const char *path, int flags, ...) {
    va_list a; va_start(a, flags); int mode = flags & O_CREAT ? va_arg(a, int) : 0; va_end(a);
    int fd = openat(dir, path, flags, mode); note(dir, path); return fd;
}
#define SWAP(a, b) __attribute__((used, section("__DATA,__interpose"))) static struct { const void *n, *o; } s_##b = { (void *)a, (void *)b }
SWAP(w_open, open); SWAP(w_openat, openat);
"""


def environment(home):
    # A page is refused while a folder above the install changes, so temporary
    # files get their own folder.
    scratch = home / "tmp"
    scratch.mkdir(exist_ok=True)
    return dict(HOME=str(home), TMPDIR=str(scratch), PATH="/usr/bin:/bin")


@contextlib.contextmanager
def process(args, **options):
    child = subprocess.Popen(args, start_new_session=True, **options)
    try:
        yield child
    finally:
        # macOS reports a group with only exited processes as not permitted.
        with contextlib.suppress(ProcessLookupError, PermissionError):
            os.killpg(child.pid, signal.SIGKILL)
        child.wait(timeout=5)
        # On Linux each program has a group of its own. Stop what this test's
        # own folder started, or it keeps the page's port.
        for pid, _, command in tree():
            if command.startswith(f"{options['cwd']}/"):
                with contextlib.suppress(ProcessLookupError):
                    os.kill(pid, signal.SIGKILL)


class Witness:
    """Record every open with its process, outside the program under test."""

    def __init__(self, work):
        self.work, self.count = work, 0
        if mac:
            source = work / "witness.c"
            source.write_text(WITNESS)
            self.library = work / "witness.dylib"
            subprocess.run(["/usr/bin/cc", "-dynamiclib", "-o", self.library, source], check=True)

    def start(self, args, env):
        self.count += 1
        self.log = self.work / f"opens-{self.count}"
        if mac:
            env = dict(env, DYLD_INSERT_LIBRARIES=str(self.library), KEY_WITNESS_LOG=str(self.log))
            return args, env
        return ["strace", "-f", "-qq", "-y", "-e", "trace=open,openat,openat2,clone,clone3,fork,vfork", "-o", str(self.log), *args], env

    def opens(self):
        """pid -> the paths it tried to open, including refused opens."""
        found, starting, thread_of = {}, {}, {}
        for line in self.log.read_text(errors="replace").splitlines():
            pid, rest = line.split(maxsplit=1)
            if not mac:
                # strace names the thread. Follow each start to its process.
                start = re.match(r"(<\.\.\. )?v?(?:fork|clone3?)\b", rest)
                if start:
                    if not start[1]:
                        starting[pid] = "CLONE_THREAD" in rest
                    child = re.search(r"= (\d+)$", rest)
                    if child and starting.pop(pid):
                        thread_of[int(child[1])] = int(pid)
                    continue
                call = re.search(r'open(?:at2?)?\((?:[A-Z_]+|\d+)?(?:<([^>]*)>)?(?:, )?"([^"]*)"', rest)
                if not call:
                    continue
                rest = f"{call[1] or ''}/{call[2]}"
            found.setdefault(int(pid), []).append(re.sub("/+", "/", rest))
        processes = {}
        for pid, paths in found.items():
            while pid in thread_of:
                pid = thread_of[pid]
            processes.setdefault(pid, []).extend(paths)
        return processes


def keys(paths, data):
    return sorted({p for p in paths if p.startswith((str(data), str(data.resolve()))) and KEYS.search(p)})


def listening():
    with socket.socket() as probe:
        return probe.connect_ex(("127.0.0.1", PORT)) == 0


@contextlib.contextmanager
def logged(path):
    """Show the program's own output when a step fails."""
    with open(path, "wb") as log:
        try:
            yield log
        except BaseException:
            print(path.read_text(errors="replace")[-6000:], file=sys.stderr)
            raise


def wait_page(child, seconds=180):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        assert child.poll() is None, f"Home exited with {child.returncode} before it answered"
        try:
            with urllib.request.urlopen(URL, timeout=120) as page:
                assert page.status == 200
                return page.read()
        except urllib.error.HTTPError as error:
            raise AssertionError(f"Home answered {error.code}: {error.read(500)!r}") from None
        except OSError:
            time.sleep(0.2)
    raise AssertionError("Home did not answer")


def tree():
    """Running processes. One that exited but was not collected is gone."""
    rows = subprocess.run(["ps", "-axo", "pid=,ppid=,state=,command="],
                          capture_output=True, text=True, check=True).stdout
    found = [row.split(maxsplit=3) for row in rows.splitlines()]
    return [(int(row[0]), int(row[1]), row[3]) for row in found if len(row) == 4 and row[2][0] != "Z"]


def home_children(binary):
    """The program's own processes: the one a person started, and Home, which runs from checked bytes."""
    rows = tree()
    first = {pid: ppid for pid, ppid, command in rows if command.startswith(f"{binary} home --browser")}
    homes = {pid: ppid for pid, ppid, command in rows if ppid in first and command.endswith(" home --browser --no-open")}
    return {**first, **homes}


def program(pid, command):
    """The digest of a running helper. macOS starts a checked copy with another name."""
    copy = re.match(r".*?/provider-copies/[^/]+/\S+", command)
    try:
        return fixture["sha"](Path(f"/proc/{pid}/exe") if not mac else Path(copy[0] if copy else command))
    except OSError:
        return None


def helper_runs(name, data, owner, seconds=20):
    """Exactly this process started the helper."""
    wanted, deadline = fixture["sha"](data / "bin" / name), time.monotonic() + seconds
    while time.monotonic() < deadline:
        owners = {ppid for pid, ppid, command in tree()
                  if ppid != 1 and str(data) in command and program(pid, command) == wanted}
        if owners:
            assert owners == {owner}, f"{name} belongs to {owners}, not {owner}"
            return
        time.sleep(0.2)
    raise AssertionError(f"nobody started {name}: {[row for row in tree() if row[1] == owner]}")


def nothing_left(home, seconds=30):
    """No program that this install started may outlive Runtime."""
    deadline = time.monotonic() + seconds
    while left := [command for *_, command in tree() if f"{home}/" in command]:
        assert time.monotonic() < deadline, f"still running: {left}"
        time.sleep(0.2)


def gone(pids, seconds=30):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if not {pid for pid, *_ in tree()} & set(pids):
            return
        time.sleep(0.2)
    raise AssertionError(f"still running: {pids}")


def snapshot(data):
    # Compare metadata without reading the key or following links.
    return {p: (st.st_ino, st.st_size, st.st_ctime_ns, st.st_mtime_ns)
            for p in [data, *data.rglob("*")] for st in [p.lstat()]}


def refuses_without_installer_identity(witness, binary, data, home):
    """Nothing is read or changed, whoever starts Home and whatever the key is."""
    expected = ("Error: Managed Home cannot start because the installer did not provide a trusted identity. "
                "Ask your administrator to complete setup.")
    key, saved = data / "identity/device.key", home / "saved.key"
    key.rename(saved)
    for host, state in [("0", "installed"), ("1", "installed"), ("1", "missing"), ("0", "link")]:
        if state == "installed" and not key.exists():
            saved.rename(key)
        elif state == "missing":
            key.rename(saved)
        elif state == "link":
            key.symlink_to("device.key")
        before = snapshot(data)
        refuses(witness, binary, data, home, expected, may_read=False, host=host, exact=True)
        assert snapshot(data) == before, f"the refusal changed the installation (host={host}, key={state})"
    key.unlink()
    saved.rename(key)


def refuses(witness, binary, data, home, expected, may_read=True, host="0", seconds=60, exact=False):
    """No page, no Home process, and nothing recreated or repaired."""
    key = data / "identity/device.key"
    before = key.lstat() if os.path.lexists(key) else None
    args, env = witness.start([str(binary), "home", "--browser", "--no-open"], dict(environment(home), ELASTOS_UPDATE_CONTROLLER_HOST=host))
    with tempfile.TemporaryFile(dir=home) as log, process(
            args, cwd=home, env=env, stdout=log, stderr=subprocess.STDOUT) as child:
        status = child.wait(timeout=seconds)
        log.seek(0)
        output = log.read().decode(errors="replace")
    assert status == 1 and (output == expected + "\n" if exact else expected in output), (status, output)
    assert not listening(), "a refused start left the page open"
    assert "Home: http" not in output
    after = key.lstat() if os.path.lexists(key) else None
    assert (before and (before.st_ino, before.st_size, before.st_mtime_ns)) == \
        (after and (after.st_ino, after.st_size, after.st_mtime_ns)), "the refusal changed the key"
    processes = witness.opens()
    # A second process of this program would have opened its own library files.
    assert len([p for p in processes if processes[p]]) <= 1, sorted(processes)
    if not may_read:
        assert not any(keys(paths, data) for paths in processes.values())
    print("refused:", output.strip().splitlines()[-1])


def ask_pages():
    """Ask as Home's own page does. Every page must exist and give an answer."""
    answers = {}
    for method, paths in KEY_PAGES.items():
        for path in paths:
            request = urllib.request.Request(
                f"http://localhost:{PORT}{path}", data=b"{}" if method == "POST" else None, method=method,
                headers={"Content-Type": "application/json", "Origin": f"http://localhost:{PORT}",
                         "Sec-Fetch-Site": "same-origin", "Sec-Fetch-Mode": "cors", "Sec-Fetch-Dest": "empty"})
            try:
                with urllib.request.urlopen(request, timeout=120) as reply:
                    answers[path] = reply.status, reply.read(4000)
            except urllib.error.HTTPError as error:
                answers[path] = error.code, error.read(4000)
    assert not any(status == 404 for status, _ in answers.values()), f"a page moved: {answers}"
    assert answers["/healthz"] == (200, b"OK"), answers["/healthz"]
    assert answers["/home/"][0] == 200 and b"<html" in answers["/home/"][1].lower(), answers["/home/"]
    return answers


def managed_start(witness, binary, data, home):
    args, env = witness.start([str(binary), "home", "--browser", "--no-open"], environment(home))
    with logged(home / "managed.log") as log, process(
            args, cwd=home, env=env, stdout=log, stderr=subprocess.STDOUT) as child:
        page = wait_page(child)
        assert b"<html" in page.lower()
        pair = home_children(binary)
        (runtime_pid, home_pid), = [(parent, pid) for pid, parent in pair.items() if parent in pair]
        owner = subprocess.run(["lsof", "-nP", "-a", "-p", str(home_pid), f"-iTCP:{PORT}", "-sTCP:LISTEN", "-t"],
                               capture_output=True, text=True).stdout.split()
        assert owner == [str(home_pid)], f"the page belongs to {owner}, not Home {home_pid}"
        helper_runs("object-provider", data, home_pid)
        helper_runs("localhost-provider", data, runtime_pid)
        known = {fixture["sha"](p) for p in (data / "bin").iterdir()}
        others = [row for row in tree() if row[1] in (runtime_pid, home_pid) and row[0] != home_pid
                  and program(row[0], row[2]) not in known]
        assert not others, f"an unlisted program runs: {others}"
        answers = ask_pages()
        opened = witness.opens()
        if not mac:
            # A thread the witness cannot place would hide what it opened.
            threads = {int(t.name) for pid in (runtime_pid, home_pid) for t in Path(f"/proc/{pid}/task").iterdir()}
            assert not (threads - {runtime_pid, home_pid}) & set(opened), "the witness lost track of a thread"
        assert any(p.endswith("/identity/device.key") for p in opened[runtime_pid]), \
            "the witness did not see Runtime open the key"
        assert opened.get(home_pid), "the witness did not see Home"
        assert keys(opened[home_pid], data) == [], f"Home opened {keys(opened[home_pid], data)}"
        yield runtime_pid, home_pid
        opened = witness.opens()
        assert keys(opened[home_pid], data) == [], f"Home opened {keys(opened[home_pid], data)}"
        print(f"Runtime {runtime_pid} opened {len(keys(opened[runtime_pid], data))} key files, "
              f"Home {home_pid} opened none of its {len(opened[home_pid])} files")
        for path, (status, body) in answers.items():
            if (status, body) != ORDINARY[path] and path != "/home/":
                print(f"  {path}: ordinary {ORDINARY[path][0]} {ORDINARY[path][1][:90]!r}, managed {status} {body[:160]!r}")


def gives_up_on_a_kept_lock(witness, binary, data, home):
    """Another program keeps a file lock. Runtime must stop and free the install."""
    path = data / "ElastOS/System/Auth/audit-chain-required.json.lock"
    with open(path, "r+b") as lock, logged(home / "kept-lock.log") as log:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        args, env = witness.start([str(binary), "home", "--browser", "--no-open"], environment(home))
        started = time.monotonic()
        with process(args, cwd=home, env=env, stdout=log, stderr=subprocess.STDOUT) as child:
            status = child.wait(timeout=180)
            took = time.monotonic() - started
            output = (home / "kept-lock.log").read_text(errors="replace")
            assert status == 1 and "could not finish checking local files in time" in output, status
            # The lock is still taken here, so only the end of Runtime frees the install.
            assert not listening() and not home_children(binary)
            nothing_left(home)
    print(f"a lock kept by another program: Runtime stopped after {took:.0f} seconds")


managed = contextlib.contextmanager(managed_start)

with tempfile.TemporaryDirectory(dir=root) as work:
    home = Path(work).resolve()
    data = home / ("Library/Application Support/elastos" if mac else ".local/share/elastos")
    data.mkdir(parents=True)
    binary = home / "elastos"
    shutil.copy(runtime, binary)
    helper = fixture["fixture_records_module"]().stage_bundle_helper(bundle_cid, parent=home)
    shutil.copytree(root / "capsules/home", data / "capsules/home")
    (data / "bin").mkdir()
    helpers = {}
    for name, built in {"localhost-provider": localhost, "object-provider": library}.items():
        provider = data / "bin" / name
        shutil.copy(built, provider)
        provider.chmod(0o755)
        helpers[name] = json.loads((root / "components.json").read_text())["external"][name]
        row = helpers[name]["platforms"].setdefault(fixture["component_platform"](), {"install_path": f"bin/{name}"})
        row.update(checksum="sha256:" + fixture["sha"](provider), size=provider.stat().st_size)
    (data / "components.json").write_text(json.dumps(dict(schema="elastos.components/v1",
        external={"home": dict(install_path="capsules/home", platforms={"*": {}}), **helpers},
        capsules={}, profiles={})))
    fixture["sign_install"](home, data, binary, environment, bundle_cid_bin=helper)
    assert not listening(), f"port {PORT} is in use on this computer"
    witness = Witness(home)
    start = [str(binary), "home", "--browser", "--no-open"]

    # The control: an unmanaged Home is one process and opens the key itself.
    # Start it as the update controller's child, which serves the page directly.
    args, env = witness.start(start, dict(environment(home), ELASTOS_UPDATE_CONTROLLER_HOST="1"))
    with logged(home / "unmanaged.log") as log, process(
            args, cwd=home, env=env, stdout=log, stderr=subprocess.STDOUT) as child:
        wait_page(child)
        (only, _), = home_children(binary).items()
        ORDINARY = ask_pages()
        assert any(p.endswith("/identity/device.key") for p in witness.opens()[only])
        os.kill(only, signal.SIGTERM)
        gone([only])
    print("control: an unmanaged Home opens identity/device.key in its own process")

    # Real key files, so that only the refusal can keep Home away from them.
    mask = os.umask(0o077)
    for name in ["shares/signing.key", "publisher/signing.key", "providers/model-provider/secrets/model_hosted-a"]:
        path = data / name
        path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        if not path.exists():
            path.write_bytes(os.urandom(32))
            path.chmod(0o600)
    os.umask(mask)
    marker = data / "managed-install"
    marker.mkdir()
    refuses_without_installer_identity(witness, binary, data, home)
    subprocess.run([binary, "managed-enroll", "--data-dir", data], cwd=home, env=environment(home),
                   check=True, timeout=30)

    with managed(witness, binary, data, home) as (runtime_pid, home_pid):
        os.kill(runtime_pid, signal.SIGTERM)
        gone([runtime_pid, home_pid])
        nothing_left(home)
    assert not listening()
    # Home cannot outlive the process that holds its keys.
    with managed(witness, binary, data, home) as (runtime_pid, home_pid):
        os.kill(runtime_pid, signal.SIGKILL)
        gone([home_pid])
        nothing_left(home)
    assert not listening()

    # The other direction: without Home, Runtime has nothing left to serve.
    with managed(witness, binary, data, home) as (runtime_pid, home_pid):
        os.kill(home_pid, signal.SIGKILL)
        gone([runtime_pid, home_pid])
        nothing_left(home)
    assert not listening()

    gives_up_on_a_kept_lock(witness, binary, data, home)
    with managed(witness, binary, data, home) as (runtime_pid, home_pid):
        os.kill(runtime_pid, signal.SIGTERM)
        gone([runtime_pid, home_pid])

    key = data / "identity/device.key"
    saved = home / "saved.key"
    key.rename(saved)
    refuses(witness, binary, data, home, "Error: ")
    assert not key.exists(), "a refused start created a new key"
    key.write_bytes(os.urandom(32))
    refuses(witness, binary, data, home, "installed identity changed")
    key.unlink()
    key.symlink_to(saved)
    refuses(witness, binary, data, home, "Error: ")
    key.unlink()
    saved.rename(key)
    key.chmod(0o000)
    refuses(witness, binary, data, home, "Error: ")
    key.chmod(0o600)
    with managed(witness, binary, data, home):
        pass
print("managed Home key separation: PASS")
PY
