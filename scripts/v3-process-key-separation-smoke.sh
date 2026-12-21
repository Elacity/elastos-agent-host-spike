#!/bin/bash
# Check the missing installer identity refusal during recovery, before gateway startup.
set -eu
exec python3 -IB - "$0" "$@" <<'PY'
import contextlib, json, os, re, runpy, shutil, signal, subprocess, sys, tempfile
from pathlib import Path

if len(sys.argv) != 4:
    raise SystemExit("usage: v3-process-key-separation-smoke.sh ELASTOS BUNDLE_CID")
script, runtime, bundle_cid = sys.argv[1:]
root = Path(script).resolve().parents[1]
fixture = runpy.run_path(str(root / "scripts/holder-canary-fixture.py"))
mac = sys.platform == "darwin"
os.umask(0o077)


def environment(home):
    return dict(HOME=str(home), TMPDIR=str(home), PATH="/usr/bin:/bin")


@contextlib.contextmanager
def process(args, **options):
    child = subprocess.Popen(args, start_new_session=True, **options)
    try:
        yield child
    finally:
        with contextlib.suppress(ProcessLookupError):
            os.killpg(child.pid, signal.SIGKILL)
        child.wait(timeout=5)


def managed_home_refuses_missing_installer_identity(home, binary, data):
    expected = ("Error: Managed Home cannot start because the installer did not provide a trusted identity. "
                "Ask your administrator to complete setup.")
    key = data / "identity/device.key"
    assert key.is_file()

    def snapshot():
        # Compare metadata without reading the key or following links.
        return {p: (st.st_ino, st.st_size, st.st_ctime_ns, st.st_mtime_ns)
                for p in data.rglob("*") for st in [p.lstat()]}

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
    marker = data / "managed-install"
    marker.mkdir()
    managed_home_refuses_missing_installer_identity(home, binary, data)
PY
