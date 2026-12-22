#!/bin/bash
# An ordinary Home serves its page. A managed one refuses without an installer identity, before gateway startup.
set -eu
exec python3 -IB - "$0" "$@" <<'PY'
import contextlib, json, os, re, runpy, shutil, signal, socket, subprocess, sys, tempfile, time
import urllib.error, urllib.request
from pathlib import Path

if len(sys.argv) != 4:
    raise SystemExit("usage: v3-process-key-separation-smoke.sh ELASTOS BUNDLE_CID")
script, runtime, bundle_cid = sys.argv[1:]
root = Path(script).resolve().parents[1]
fixture = runpy.run_path(str(root / "scripts/holder-canary-fixture.py"))
mac = sys.platform == "darwin"
os.umask(0o077)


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


def ordinary_home_still_starts(home, binary):
    """The control: without the marker the same program serves its page."""
    with socket.socket() as probe:
        assert probe.connect_ex(("127.0.0.1", 8090)) != 0, "port 8090 is in use on this computer"
    # Start as the update controller's child, which serves the page directly.
    env = dict(environment(home), ELASTOS_UPDATE_CONTROLLER_HOST="1")
    with open(home / "ordinary.log", "wb") as log, process(
            [binary, "home", "--browser", "--no-open"], cwd=home, env=env,
            stdout=log, stderr=subprocess.STDOUT) as child:
        deadline, answer = time.monotonic() + 180, None
        while answer is None and time.monotonic() < deadline and child.poll() is None:
            try:
                with urllib.request.urlopen("http://localhost:8090/home/", timeout=120) as page:
                    answer = page.status, page.read()
            except urllib.error.HTTPError as error:
                answer = error.code, error.read(500)
            except OSError:
                time.sleep(0.2)
        if answer is None or answer[0] != 200 or b"<html" not in answer[1].lower():
            print((home / "ordinary.log").read_text(errors="replace")[-4000:], file=sys.stderr)
            raise AssertionError(f"an ordinary Home did not serve its page: {answer}")
        child.terminate()
        child.wait(timeout=30)
    print("ordinary_home_still_starts: 200")


def managed_home_refuses_missing_installer_identity(home, binary, data):
    expected = ("Error: Managed Home cannot start because the installer did not provide a trusted identity. "
                "Ask your administrator to complete setup.")
    key = data / "identity/device.key"
    assert key.is_file()

    def snapshot():
        # Compare metadata without reading the key or following links.
        return {p: (st.st_ino, st.st_size, st.st_ctime_ns, st.st_mtime_ns)
                for p in [data, *data.rglob("*")] for st in [p.lstat()]}

    line = (expected + "\n").encode()
    for host, state in [("0", "installed"), ("1", "installed"), ("1", "missing"), ("0", "link")]:
        if state == "missing":
            key.unlink()
        elif state == "link":
            key.symlink_to("device.key")
        before = snapshot()
        env = dict(environment(home), ELASTOS_UPDATE_CONTROLLER_HOST=host)
        # Read one byte beyond the exact refusal to catch any extra output.
        with tempfile.TemporaryFile(dir=home) as log, process(
                [binary, "home", "--browser", "--no-open"], cwd=home, env=env,
                stdout=log, stderr=subprocess.STDOUT) as child:
            status = child.wait(timeout=15)
            log.seek(0)
            result = log.read(len(line) + 1)
            assert status == 1 and result == line, (status, result)
        assert snapshot() == before, "managed refusal changed the installation"
        print(f"managed_home_refuses_missing_installer_identity (host={host}, key={state}): {expected}")


with tempfile.TemporaryDirectory(dir=root) as work:
    home = Path(work)
    data = home / ("Library/Application Support/elastos" if mac else ".local/share/elastos")
    data.mkdir(parents=True)
    binary = home / "elastos"
    shutil.copy(runtime, binary)
    helper = fixture["fixture_records_module"]().stage_bundle_helper(bundle_cid, parent=home)
    shutil.copytree(root / "capsules/home", data / "capsules/home")
    component = dict(install_path="capsules/home", platforms={"*": {}})
    (data / "components.json").write_text(json.dumps(dict(schema="elastos.components/v1",
        external=dict(home=component), capsules={}, profiles={})))
    fixture["sign_install"](home, data, binary, environment, bundle_cid_bin=helper)
    with process([binary, "identity", "show"], cwd=home, env=environment(home),
                 stdout=subprocess.PIPE) as child:
        profile, _ = child.communicate(timeout=15)
        assert child.returncode == 0 and re.search(rb"^DID:\s+did:key:\S+", profile, re.M)
    ordinary_home_still_starts(home, binary)
    marker = data / "managed-install"
    marker.mkdir()
    managed_home_refuses_missing_installer_identity(home, binary, data)
PY
